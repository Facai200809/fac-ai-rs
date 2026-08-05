# Agent 运行时行为契约

> 定义 MAS Agent 层 master loop 的全部可观测行为保证。
> 实现在 `src/agent/`，覆盖 LoopEngine 状态机、Tool 系统、Hook 引擎、Session/预算、Provider 适配、持久化策略、脚本沙箱。
>
> 与其他契约的关系：
> - `database-contract.md` 定义表结构（本文件定义 agent 层如何读写）
> - `api-contract.md` 定义 HTTP 端点（本文件定义 agent CLI 与 gateway 的协作边界）

---

## 1. Master Loop 循环行为

### 状态机流转

LoopEngine `run()` **MUST** 按以下状态机执行：

```
INIT
  │ session.append(user_msg)
  │ store.save_msg(user_msg)              ← 持久化（可选）
  ▼
REASON ◀─────────────────────────────────┐
  │ sink.set_turn(turn)                   │
  │ provider.chat_stream(history, tools, sink) │
  │ store.save_msg(assistant_msg, turn)   ← 持久化
  ▼                                       │
CAP: 预算/状态同步                          │
  │ store.update_status("running", ...)   │
  ▼                                       │
终止判断                                    │
  ├─ EndTurn ────▶ Completed              │
  ├─ 预算耗尽 ──▶ BudgetExhausted         │
  ├─ 终止工具 ──▶ Completed               │
  │                                       │
  └─ ToolUse                              │
       ▼                                  │
  DISPATCH (只读并行 / 有状态串行)          │
       │ store.save_tool_execution(...)   │
       ▼                                  │
  FEEDBACK ───────────────────────────────┘
  session.append(tool_result_msg)
  store.save_msg(tool_result_msg, turn)
```

### 循环结果（LoopOutcome）

循环结束 **MUST** 返回以下三种结果之一：

| 结果 | 触发条件 | DB status 值 |
|------|----------|-------------|
| `Completed { text }` | `stop_reason == EndTurn` | `"completed"` |
| `Completed { text }` | 终止工具（`finish` / `ask_user`）触发 | `"completed"` |
| `Completed { text }` | `stop_reason` 非 `ToolUse` 非 `EndTurn`（如 `MaxTokens`） | `"completed"` |
| `BudgetExhausted { turns, cost_usd, partial }` | 轮次或成本超限 | `"budget_exhausted"` |

### 最终状态落盘

- 持久化模式下，`run()` 返回前 **MUST** 调用 `store.update_status(status, turns, cost)` 统一更新最终状态。
- `status` 值由 `LoopOutcome` 决定：`Completed` → `"completed"`，`BudgetExhausted` → `"budget_exhausted"`。

---

## 2. 双模式运行

### 模式判定

运行模式由 `conversation_id: Option<i64>` 决定：

| 模式 | conversation_id | store | DB 连接 | 适用场景 |
|------|----------------|-------|---------|----------|
| 持久化模式 | `Some(id)` | `Some(ConversationContext)` | 需要 | 产品级运行 |
| 纯内存模式 | `None` | `None` | 不需要 | 测试 / CLI 快速验证 |

### 保证

- 纯内存模式下，所有 `store.save_*` / `store.update_*` 调用 **MUST** 被跳过。
- 同一套 LoopEngine 代码 **MUST** 能同时跑两种模式，不允许用条件编译或分支裁剪核心逻辑。
- 持久化模式下，agent 层 **MUST NOT** 直接操作 `tenant_id` / `user_id`，身份信息由 `ConversationContext` 一次性解析并缓存。

---

## 3. Tool 系统

### Tool trait 契约

每个工具 **MUST** 实现以下接口：

| 方法 | 返回类型 | 保证 |
|------|----------|------|
| `name()` | `&str` | 全局唯一标识，LLM 用此名称发起调用 |
| `description()` | `&str` | 注入 LLM 的 system prompt |
| `schema()` | `serde_json::Value` | 参数 JSON Schema |
| `read_only()` | `bool` | 默认 `false`；`true` 获得并行 batch 调度 |
| `is_terminal()` | `bool` | 默认 `false`；`true` 表示调用后 LoopEngine 终止循环 |
| `call(args, ctx)` | `ToolResult` | 执行工具，失败时返回 `is_error = true`（不 panic / 不中断 loop） |

### 调度策略

LoopEngine 的 `dispatch_tools` **MUST** 按 `read_only()` 分两组执行：

| 分组 | 执行方式 | 排序 |
|------|----------|------|
| 只读工具（`read_only() == true`） | `futures::future::join_all` 并行 batch | 结果按原始 `tool_use_id` 顺序排序 |
| 有状态工具（`read_only() == false`） | 串行逐个执行 | 结果按原始 `tool_use_id` 顺序排序 |

- 排序后 **MUST** 保证回传给 LLM 的结果顺序与 LLM 请求的 `tool_calls` 顺序一致。

### ToolRegistry 契约

| 行为 | 保证 |
|------|------|
| 注册（`register`） | 重复 name 覆盖并 `warn!` 日志 |
| 查找（`get`） | 按名称查找，未注册返回 `None` |
| 工具规格（`tool_specs`） | 汇总全部工具的 `(name, description, schema)` 供 Provider 注入 LLM |

### ToolContext 身份注入

- `ToolContext` 的 `conversation_id` / `tenant_id` / `user_id` **MUST** 由 `Session::tool_context()` 自动填充。
- 工具实现者 **MUST NOT** 从外部参数获取身份信息。
- `conversation_id` 为 `None` 时，工具 **SHOULD** 跳过 DB 相关操作。

### 工具执行结果（ToolResult）

| 字段 | 语义 |
|------|------|
| `tool_use_id` | 对应 LLM 分配的调用 ID |
| `content` | 返回给 LLM 的文本内容 |
| `is_error` | `true` = 可恢复错误，loop 继续运行让 agent 自我修正；`false` = 成功 |

- 工具执行失败 **MUST** 返回 `ToolResult::error`（`is_error = true`），**MUST NOT** panic 或中断循环。
- 未知工具名 **MUST** 返回 `ToolResult::error("未知工具：xxx")`。

---

## 4. Hook 引擎

### 拦截点

| 拦截点 | 时机 | 返回值 | 能力 |
|--------|------|--------|------|
| `PreToolUse` | 工具执行前 | `HookDecision` | 拦截 / 修改参数 / 放行 |
| `PostToolUse` | 工具执行后 | `()`（无返回） | 审计 / 日志 / 后处理 |

### PreToolUse 决策合并规则

当多个 Hook 注册时，`HookEngine::pre_tool_use` **MUST** 按以下规则合并决策：

| 优先级 | 决策 | 行为 |
|--------|------|------|
| 最高 | `Deny` | 任一 Hook 返回 Deny → 拦截（取第一个 Deny 的 reason） |
| 中 | `Modify` | 以最后一个 Modify 的 `new_args` 为准 |
| 最低 | `Allow` | 全部 Allow → 放行 |

### Hook 拦截行为

- `Deny` 时 **MUST NOT** 执行工具，**MUST** 返回 `ToolResult::error("工具被拦截：{reason}")`，`denied_by_hook` 记录为 `"pre_tool_use"`。
- `Modify` 时 **MUST** 用 `new_args` 替换原始参数后正常执行。
- `Allow` 时正常执行。

### 内置 Hook

| Hook | point | 行为 |
|------|-------|------|
| `AuditHook` | `PreToolUse` | 记录工具调用日志（`info!`），始终 `Allow` |
| `DoomLoopHook` | `PreToolUse` | 滑动窗口内检测相同 `(tool_name, args)` 重复次数超阈值 → `Deny` |

### 设计保证

- `HookEngine` 可以为空（默认），LoopEngine 照常工作。
- Hook **MUST NOT** 直接修改 LoopEngine 状态，只能通过返回 `HookDecision` 间接影响。

---

## 5. Session 与预算

### Session 职责

Session 是纯内存状态容器，**MUST NOT** 持有 DB 连接：

| 组件 | 持有者 | 职责 |
|------|--------|------|
| `Session` | 调用方（`&mut Session` 传入 `run()`） | 对话历史 + 预算追踪 + workspace 路径 |
| `ConversationContext` | LoopEngine（`Option<ConversationContext>`） | DB 连接 + 缓存身份 + 全部持久化操作 |

### Budget 预算追踪

| 字段 | 语义 | 熔断条件 |
|------|------|----------|
| `turns` | 已执行轮次 | `max_turns > 0 && turns >= max_turns` |
| `cost_usd` | 已消耗成本（美元） | `max_cost_usd > 0.0 && cost_usd >= max_cost_usd` |
| `max_turns` | 轮次上限 | `0` = 无限制 |
| `max_cost_usd` | 成本上限 | `0.0` = 无限制 |

- 预算检查在每轮 REASON 之后、DISPATCH 之前执行（CAP 阶段）。
- 预算耗尽 **MUST** 立即返回 `LoopOutcome::BudgetExhausted`，**MUST NOT** 继续执行工具调度。

### Workspace 隔离

| 模式 | workspace 路径 | 创建时机 |
|------|---------------|----------|
| 持久化模式 | `{workspace_root}/conv-{conversation_id}/` | `session.ensure_workspace()` 调用时自动创建 |
| 纯内存模式 | `{workspace_root}/tmp-{session_id}/` | 同上 |

- 不同 conversation 的文件 **MUST** 物理隔离，工具的路径操作 **MUST** 以 workspace 为根做边界检查。

---

## 6. Provider 适配

### LlmProvider trait

| 方法 | 输入 | 输出 | 保证 |
|------|------|------|------|
| `chat()` | `&ConversationHistory` + `&[ToolSpec]` | `ProviderResponse` | 完整响应（非流式） |
| `chat_stream()` | `&ConversationHistory` + `&[ToolSpec]` + `&dyn StreamEventSink` | `ProviderResponse` | 流式消费 chunk 经 sink 发布事件，流结束后返回完整响应 |

- LoopEngine 使用 `chat_stream()` 进行推理——与 `chat()` 行为一致，返回完整的 `ProviderResponse` 后才做决策。
- `chat_stream()` 有默认实现（退化为 `chat()`），不支持流式的 Provider 或测试 Mock 无需额外编码。
- 流式事件经 `StreamEventSink` 发布，但 **MUST NOT** 影响循环决策——事件只是 UX 优化。

### StreamEventSink trait

| 方法 | 语义 |
|------|------|
| `emit(event)` | 发布一个 `AgentStreamEvent`，失败返回 Err（调用方 warn 不中断） |
| `set_turn(turn)` | 更新当前轮次（LoopEngine 每轮推理前调用） |

两种实现：
- `RedisStreamSink`：发布到 redis pub/sub（持久化模式）
- `NoopSink`：丢弃所有事件（纯内存模式 / 测试）

### 流式事件类型（AgentStreamEvent）

采用 start / delta / end 生命周期模式，每组共享 `message_id`：

| 生命周期 | text（通用载体） | reason（推理） | tool（工具调用） |
|:---:|:---:|:---:|:---:|
| start | `TextStart { message_id, meta }` | `ReasonStart { message_id }` | `ToolStart { message_id, tool_name }` |
| delta | `TextDelta { message_id, delta }` | `ReasonDelta { message_id, delta }` | `ToolDelta { message_id, delta }` |
| end | `TextEnd { message_id, whole }` | `ReasonEnd { message_id }` | `ToolEnd { message_id }` |

外加流级别事件（无 message_id）：`StreamStart` / `StreamEnd { stop_reason }` / `StreamError { error }`。

- `message_id`：text/reason 用 UUID，tool 用 `tool_call_id`。
- `meta`：TextStart 的可选信封头，当前始终 `None`，后续扩展占位。
- `whole`：TextEnd 的完整文本，从聚合结果填充。

### Redis pub/sub channel 命名

- Channel 规则：`agent:stream:{conversation_id}`
- 事件经 `StreamEventEnvelope` 包装（附加 conversation_id / session_id / turn / sequence / timestamp）后序列化为扁平 JSON 发布。
- emit 失败 **MUST** 仅 warn 日志，不中断 loop。

### StopReason 枚举

| 变体 | 语义 | LoopEngine 行为 |
|------|------|----------------|
| `EndTurn` | 模型主动结束（最终文本回答） | 返回 `Completed` |
| `ToolUse` | 模型请求调用工具 | 进入 DISPATCH |
| `MaxTokens` | 达到最大 token 数 | 返回 `Completed`（视为完成） |
| `Other(String)` | provider 特定原因 | 返回 `Completed`（视为完成） |

### 成本计算

- Provider **MUST** 在 `ProviderResponse.cost_usd` 中回传本次推理的美元成本。
- 成本由 `model_pricing()` 查询模型价格表计算：`(input_tokens / 1M) * input_price + (output_tokens / 1M) * output_price`。
- 未收录的模型 **MUST** 返回 `0.0`（成本计算跳过，`warn!` 日志）。
- 价格表使用前缀匹配（如 `deepseek-chat` 匹配 `deepseek-chat-v3`）。

### 已收录模型定价

| 模型前缀 | input $/M | output $/M |
|----------|-----------|------------|
| `deepseek-v4-flash` | 0.14 | 0.28 |
| `deepseek-chat` / `deepseek-v3` | 0.27 | 1.10 |
| `deepseek-reasoner` / `deepseek-r1` | 0.55 | 2.19 |
| `gpt-4o-mini` | 0.15 | 0.60 |
| `gpt-4o` | 2.50 | 10.00 |
| `gpt-4-turbo` | 10.00 | 30.00 |
| `claude-3-5-sonnet` | 3.00 | 15.00 |
| `claude-3-5-haiku` | 0.80 | 4.00 |
| `claude-3-opus` | 15.00 | 75.00 |

> 价格来源：各 provider 官方定价，后续迁移到配置文件。

---

## 7. 持久化策略

### 持久化时机（持久化模式）

| 事件 | 持久化动作 | 失败行为 |
|------|-----------|----------|
| 用户输入 INIT | `save_msg(user_msg, turn=None)` | `?` 向上传播（中断） |
| LLM 返回 assistant 消息 | `save_msg(assistant_msg, turn=Some(n))` | `?` 向上传播（中断） |
| 工具执行结果 feedback | `save_msg(tool_result_msg, turn=Some(n))` | `?` 向上传播（中断） |
| 每轮 CAP 状态同步 | `update_status("running", turns, cost)` | `?` 向上传播（中断） |
| 工具执行审计 | `save_tool_execution(...)` | **仅 `warn!` 日志**（不中断 loop） |
| 循环结束最终状态 | `update_status("completed"/"budget_exhausted", turns, cost)` | `?` 向上传播（中断） |

### 错误传播分层

| 错误类型 | 传播方式 | 理由 |
|----------|----------|------|
| Provider 调用失败（网络等） | `?` 向上传播 | 不可恢复的基础设施错误 |
| 消息落盘失败 | `?` 向上传播 | 数据完整性优先，消息丢失不可接受 |
| 审计写入失败 | `warn!` 日志 | 可观测性降级，不影响主流程 |
| 工具执行失败 | `ToolResult::error`（`is_error = true`） | agent 自我修正 |

### ConversationContext 身份解析

- `ConversationContext::new(db, conv_id)` **MUST** 一次性查询 conversation 记录，缓存 `tenant_id` 和 `user_id`。
- 后续所有持久化操作 **MUST** 复用缓存身份，**MUST NOT** 重复查询。
- 不同操作对身份的依赖：`save_msg` / `save_tool_execution` 只需 `tenant_id`；`save_memory` 还需 `user_id`。

### 工具执行审计截断

- `args` JSON **MUST** 截断到 4KB。
- `result_summary` 文本 **MUST** 截断到 4KB（在 UTF-8 字符边界处截断）。
- 截断后 **MUST** 追加 `...(truncated)` 标记。

---

## 8. 脚本沙箱安全

### 安全保证

- 沙箱是 `run_script` 工具的 **固有属性**，**不可选、不可绕过**。
- LLM 调用 `run_script` 时只提供 `code` 参数，脚本执行 **MUST** 走 Deno 沙箱。
- 不存在"不开沙箱直接跑"的选项——这是工具内部硬编码行为，不是 LLM 可配置的参数。

### 两道安全防线

| 防线 | 实现 | 拦截内容 |
|------|------|----------|
| 依赖白名单 | `DependencyAllowlist` | 只允许 `jsr:@std/*` 标准库前缀；其他三方库被拒绝 |
| 静态安全校验 | `ScriptValidator` | 禁止 `Deno.exit` / `Deno.env` / `eval` / `import()` 等危险 API；文件读写限 workspace 目录 |

### 执行约束

| 约束 | 保证 |
|------|------|
| 文件读写 | **MUST** 限制在 `ctx.workspace` 目录内，路径穿越（`../`）**MUST** 被阻止 |
| 网络访问 | Deno 默认无网络权限（`--no-allow-net`） |
| 环境变量 | **MUST NOT** 访问宿主环境变量 |
| 进程退出 | **MUST NOT** 调用 `Deno.exit()` |
| 动态执行 | **MUST NOT** 使用 `eval` / `new Function` / 动态 `import()` |

### workspace 路径安全

- `read_data` / `write_data` / `run_script` 工具的路径操作 **MUST** 以 `ctx.workspace` 为根。
- 路径安全检查 **MUST** 使用词法分析（逐组件跟踪深度），阻止 `../` 目录穿越。
- 符号链接 **SHOULD** 被拒绝或解析后重新验证。

---

## 9. 内置工具集

### 工具清单

| 工具 | 模块 | `read_only` | `is_terminal` | 安全约束 |
|------|------|:-----------:|:-------------:|----------|
| `run_script` | script | ✗ | | Deno 沙箱 + 依赖白名单 + 静态校验 |
| `read_data` | data | ✓ | | 路径限制在 workspace 内 |
| `write_data` | data | ✗ | | 路径限制在 workspace 内 |
| `http_request` | http | ✗ | | 域名白名单（支持子域名后缀匹配） |
| `web_search` | search | ✓ | | — |
| `web_fetch` | search | ✓ | | — |
| `memory_read` | memory | ✓ | | 按 `tenant_id` + `user_id` scope |
| `memory_write` | memory | ✗ | | 按 `tenant_id` + `user_id` scope |
| `finish` | control | ✗ | ✓ | 终止循环 |
| `ask_user` | control | ✗ | ✓ | 终止循环 |

### 终止工具行为

- `finish` / `ask_user` 的 `is_terminal()` 返回 `true`。
- LoopEngine 在 DISPATCH 后检测到终止工具调用 **MUST** 提取该工具的结果内容并退出循环，返回 `LoopOutcome::Completed`。
- 终止检查 **MUST** 在 FEEDBACK（tool_result 注入上下文）之后执行。

### 注册保证

- `register_builtin_tools(registry, deno_path)` **MUST** 在 agent 启动时调用一次，注册全部 10 个工具。
- 后续 MCP / A2A 工具 **MUST** 在内置工具之后追加注册。

---

## 10. CLI 运行模式

### 命令结构

```
mas agent <COMMAND>

Commands:
  run   启动 master loop 执行任务
  demo  Provider 验证 demo（保留）
```

### run 子命令

| 参数 | 类型 | 默认值 | 说明 |
|------|------|--------|------|
| `<INPUT>` | `String`（位置参数，必填） | — | 用户输入的任务描述 |
| `--conversation-id` | `Option<i64>` | `None` | 关联的 Conversation ID（不传 = 内存模式） |
| `--max-turns` | `usize` | `50` | 最大轮次（覆盖配置） |

### 运行保证

- `--conversation-id` 为 `Some` 时 **MUST** 走持久化模式：创建 DB 连接 → `ConversationContext::new` → `update_status("running")` → LoopEngine。
- `--conversation-id` 为 `None` 时 **MUST** 走纯内存模式：不连 DB，`Session::new_in_memory` → LoopEngine。
- `mas agent run` 的最终结果 **MUST** 输出到终端（`println!`，CLI 占位输出豁免）。

---

## 11. 配置依赖

Agent 运行时依赖以下配置项（`config.toml` `[agent]` 段）：

| 配置项 | 类型 | 说明 |
|--------|------|------|
| `workspace` | String | agent 工作目录根路径 |
| `deno-path` | String | Deno 可执行文件路径 |
| `max-turns` | usize | 全局默认最大轮次 |
| `max-cost-usd` | f64 | 全局默认成本上限（美元） |
| `tool-timeout-secs` | u64 | 单次工具执行超时（秒） |

| 配置项 | 类型 | 说明 |
|--------|------|------|
| `[agent.llm] base-url` | String | LLM API 基础 URL |
| `[agent.llm] provider` | String | provider 类型（openai / deepseek / anthropic / gemini / ollama） |
| `[agent.llm] api-key` | String | LLM API Key |
| `[agent.llm] model` | String | 模型名称 |

- 配置在 `AppConfig::validate()` 中校验，非法值直接 `exit(1)`。
- API Key **MUST NOT** 在日志中打印完整明文。
