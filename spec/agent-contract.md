# Agent 运行时行为契约

> 定义 MAS Agent 层 master loop 的全部可观测行为保证。
> 实现在 `src/agent/`，覆盖 LoopEngine 状态机、Tool 系统、Hook 引擎、Session/预算、Provider 适配、持久化策略、脚本沙箱。
>
> 与其他契约的关系：
>
> - `database-contract.md` 定义表结构（本文件定义 agent 层如何读写）
>
> - `api-contract.md` 定义 HTTP 端点（本文件定义 agent CLI 与 gateway 的协作边界）

***

## 1. Master Loop 循环行为

### 状态机流转

LoopEngine `run()` **MUST** 按以下状态机执行：

```
INIT
  │ load_checkpoint()（持久化模式：恢复 run 快照 + 消息窗口）
  │ start_batch()（仅非空 user_input → batch +1、turn 归 0，ADR-006 修订 2026-08-11）
  │ session.append(user_msg)
  ▼
REASON ◀─────────────────────────────────┐
  │ hooks.before_inference()（相位注入）   │
  │ provider.chat_stream(history, tools, sink) │
  │ hooks.after_inference()（相位注入）    │
  ▼                                       │
CAP: 预算/状态同步                          │
  ▼                                       │
终止判断                                    │
  ├─ EndTurn ────▶ Completed              │
  ├─ 预算耗尽 ──▶ BudgetExhausted         │
  ├─ 挂起工具 ──▶ Suspended（waiting）     │
  ├─ 终止工具 ──▶ Completed               │
  ├─ LLM失败 ───▶ Failed（兜底闭环）       │
  ├─ 停止请求 ──▶ Stopped（安全点收口，ADR-025）│
  │                                       │
  └─ ToolUse                              │
       ▼                                  │
  DISPATCH (只读并行 / 有状态串行)          │
       │ ToolGate 裁决（Block>Suspend>SetResult）│
       ▼                                  │
  FEEDBACK ───────────────────────────────┘
  session.append(tool_result_msg)
  ▼
StepEnd checkpoint()（唯一写入口，单事务：
  消息 + 工具审计 + run 快照 + 会话状态）
```

### 循环结果（LoopOutcome）

循环结束 **MUST** 返回以下五种结果之一（Completed / BudgetExhausted / Suspended / Failed / Stopped，ADR-025 新增 Stopped）：

| 结果                                             | 触发条件                                                        | DB status 值          |
| ---------------------------------------------- | ----------------------------------------------------------- | -------------------- |
| `Completed { text }`                           | `stop_reason == EndTurn`                                    | `"completed"`        |
| `Completed { text }`                           | 终止工具（`finish`）触发                                            | `"completed"`        |
| `Completed { text }`                           | `stop_reason` 非 `ToolUse` 非 `EndTurn`（如 `MaxTokens`）        | `"completed"`        |
| `BudgetExhausted { turns, cost_cny, partial }` | 轮次或成本超限                                                     | `"budget_exhausted"` |
| `Suspended { text, suspended_calls }`          | 存在挂起信号（`ask_user` / Hook `Suspend` 决策）                      | `"waiting"`          |
| `Completed { text }`                           | 空响应防御：`ToolUse` 但无工具调用，或文本与工具调用均为空                          | `"completed"`        |
| `Failed { reason, turns, cost_cny, partial }`  | `provider.chat_stream()` 返回 `Err`（如 400 Bad Request / 网络中断） | `"failed"`           |
| `Stopped { partial }`                          | `/chat/stop` 协作式停止（入口 / 轮头 / chunk 安全点触发，ADR-025）           | `"stopped"`          |

> **finish 物化不变式（ADR-027）**：`LoopOutcome::Completed { text }` 的最终文本
> **MUST** 恒有一条 assistant text 消息承载——EndTurn 路径该消息天然存在；
> finish 路径 **MUST** 将 `summary` 物化为独立 assistant text 消息（与 finish 轮同坐标同事务）。
> `summary` 为空串时 **MUST** 跳过物化（不产生空消息），事件侧同样不发。
>
> **finish 最终输出拼接（ADR-046）**：`Completed.text` 恒为「正文 + `\n\n` + `summary`」——
> 无论 finish 轮是否有正文，`summary` 一律拼入最终输出；无正文时直接以 `summary` 为最终输出。
> 最终输出仅经 `Completed` 返回给调用方一次，run 内不重复重发事件。

> `ask_user` 从终止工具改为挂起工具后，不再触发 `Completed`（见 §3 挂起信号）。
>
> **空响应防御**：模型返回 `ToolUse` 但 `tool_calls` 为空（capture 异常 / 模型异常），或 `text` 与 `tool_calls` 均为空时，
> **MUST** 直接返回 `Completed`（空文本）并终止本轮——**MUST NOT** 产生空消息（不 append、不落盘），
> 避免空转无限循环与数据库脏数据（历史 BUG：数据库大量空 `[]` 消息）。

### 最终状态落盘

- 持久化模式下，`run()` 返回前 **MUST** 将最终状态经 `checkpoint()` 写入 run 快照，并同步 `chat_conversations.status`。

- `status` 值由 `LoopOutcome` 决定：`Completed` → `"completed"`，`BudgetExhausted` → `"budget_exhausted"`，`Suspended` → `"waiting"`，`Failed` → `"failed"`，`Stopped` → `"stopped"`。

- `Stopped` 的收口 checkpoint（含部分内容落盘 + `status = "stopped"`）在**安全点**完成（`persist_step(status="stopped")`），`run_core` 末尾跳过最终 checkpoint（对齐 `Suspended` 模式——一轮收口一次写）。

### 协作式停止（ADR-025）

- **信号载体**：Redis key `agent:cancel:{conversation_id}`（带 TTL 卫生性兜底），与 `chat_conversations.status` 状态机完全解耦——checkpoint **MUST NOT** 触碰该 key。

- **三级安全点**：

  1. **入口**：`run()` 在 checkpoint 恢复之后、StreamStart 之前原子消费（GETDEL，判定 + 清除合一，ADR-025 决策 5）——命中即停（pending/claimed 窗口闭合）。GETDEL 需 Redis ≥ 6.2；命令报错（版本不满足 / 连接故障）时按失败 fail-open（warn + 继续），入口即停降级为 watcher 探测（≤500ms 延迟），停止仍可达；
  2. **轮头**：每轮 REASON 前检查进程内取消令牌（覆盖工具执行期 / 轮间间隙到达的停止）；
  3. **chunk**：LLM 流式消费循环内每 chunk 检查令牌（`chat_stream_cancellable`），置位提前 break 返回部分输出（部分工具调用丢弃、成本 0）；break 后的部分响应由 run\_inner **推理后安全点**（REASON 返回后、进入正常决策逻辑前）统一判定停止并收口——该判定 **MUST** 先于决策逻辑生效（防部分响应误走 Completed 路径）。

- **令牌注入**：`RunCancel` 每 run 装配（持久化模式；纯内存模式为 None，安全点短路为 false）；watcher 以 500ms 间隔轮询 Redis 标志并置位令牌；`WatchGuard` RAII 随 run 结束中止。

- **收口 MUST**：

  - 本轮已产生的内容（用户输入 / 部分文本 / 部分推理）**MUST** 按消息格式落盘（首轮即停时用户消息不能丢）；用户消息在 POST 受理时已即时落盘（ADR-048），LoopEngine 检测到历史已含则幂等跳过，未落盘路径（直接调 run）由本收口兜底；

  - **MUST NOT** 产生空消息（无内容时 delta 为空）；**MUST NOT** 破坏 content 结构——部分工具调用在 provider 层丢弃不落盘（防 tool\_use/tool\_result 配对断裂）；

  - 部分消息组装**MUST NOT** 使用 `ProviderResponse::to_message()`（取消响应的 `Other("cancelled")` 会产出空 content 消息），按 `[Reasoning?] + [Text?]` 手工组装；

  - 终态事件 **MUST** 为 `RUN_FINISHED { outcome: Success, stopReason: "stopped" }`（outcome 枚举不变，停止表达走既有 passthrough 扩展字段，ADR-012）；

  - job **MUST** 标记 `completed`（停止是正常收口而非失败）；conversation 状态置 `stopped`（终态，后续准入走既有状态机校验）。

- **失败语义**：入口消费失败 fail-open（Redis 故障时 run 不受影响继续）；watcher 探测 / 收口删除失败仅 warn（TTL 兜底）。

- **已知限制**：工具执行期不可中断（取消在下一安全点生效）；`waiting` 会话 stop 仅返回提示（两步语义）；chunk 级中断的部分输出不计成本（`cost_cny = 0`）；无 `cancelling` 中间状态（停止过程 conversation 仍显示 `running` 直到收口）。

### LLM 调用失败兜底（闭环保证）

- `provider.chat_stream()` 返回 `Err` 时 **MUST NOT** 向上传播原始错误导致 loop 裸退。

- **MUST** 按以下顺序执行兜底闭环：

  1. 记录 `error!` 日志（含原始错误摘要）
  2. 经 `event_sink` 推送 `StreamError` 事件（前端可感知并展示错误）
  3. 将已积累的 `seed_messages` 经 `checkpoint()` 落盘（审计完整性；POST 路径用户消息已即时落盘故 seed 为空，非 POST 路径由此处兜底）
  4. 返回 `LoopOutcome::Failed { reason, turns, cost_cny, partial }`

- `run()` 末尾的最终状态 checkpoint 将 `Failed` 映射为 `status = "failed"`。

- loop **MUST** 永远以 `Completed` / `Failed` / `Suspended` / `BudgetExhausted` / `Stopped` 之一收口（ADR-025 新增 Stopped 变体）。

### 消息坐标与上下文压缩

- `Message.turn` 为 **batch 内相对轮次**；`Message.batch` 为所属批次（从 1 起；`None` = 未关联批次，如 system 消息 / 旧数据）。

- LoopEngine 生成消息 **MUST** 用 `with_coord(batch, turn)` 一次设置坐标（`with_turn` 仅测试 / 网关路径可用）。

- `load_recent_messages` 排序 **MUST** 按 `(batch DESC, turn DESC, created_at ASC)`（batch 优先）。

- 上下文压缩（`compactor`，2026-08-08 决策替代滑动窗口裁剪）：

  - 每轮 turn 结束后预估整个 `session.history` 的 token 数（纯本地预估，中英文分开，宁大勿小，不作计费依据）。

  - 预估超过 `compaction_threshold`（默认 400K）时 **MUST** 触发 LLM 摘要压缩。

  - 压缩方式：调 LLM 把整个历史浓缩为摘要文本，然后带上最新的一条 user 消息。压缩后 history 变为 `[system(base_prompt), user(最新输入)]`，摘要存入 `Session.compaction_summary` 由 ContextBuilder 每轮注入 system prompt（`## 之前对话的摘要` 段）。

  - 压缩失败时仅 warn 日志，不中断 loop（宁可用未压缩历史继续，也不能崩溃）。

  - **摘要持久化（ADR-052）**：压缩产物 **MUST** 随触发压缩当轮的 StepEnd `checkpoint()` 同事务落库到 `chat_compaction_summaries`，坐标复用当轮 `(batch, turn)`；同 `(conversation_id, batch, turn)` 幂等更新（唯一约束）。非压缩轮 **MUST** 传 `summary = None`，不重复落旧摘要。

  - **压缩连续性（ADR-052 决策 4）**：`compact_history` **MUST** 把上一次压缩摘要（`Session.compaction_summary`）作为 `prior_summary` 纳入本次压缩输入，保证多轮压缩历史连续性不断裂。

  - **不再使用滑动窗口裁剪**（`trim_to_window` / `prune_orphaned_tool_results` 已废弃）：窗口裁剪按 turn 坐标截断消息会导致 tool\_call / tool\_result 配对断裂，触发 LLM API 400 错误。

### 恢复语义（checkpoint 对称读）

- `load_checkpoint()` **MUST** 恢复 `CheckpointRestore` 的 batch / turn / total\_turns / cost\_usd / status / 消息窗口。

- 旧快照 `batch = 0` **MUST** 归一为 batch 1（旧数据视为 batch 1，后续新输入从 batch 2 起）；无快照保持 0（首次输入 = batch 1）。

- **摘要承接恢复（ADR-052）**：`load_checkpoint()` **MUST** 读该会话最后一条压缩摘要（`load_last_summary`，按 batch/turn/id 降序取最新），若有则把分界坐标 `(batch, turn)` 交给 `load_recent_messages` —— **MUST** 只拉摘要点之后的完整轮次（`batch > sb`，或 `batch == sb && turn >= st`），摘要文本随 `CheckpointRestore.summary` 返回。

- `restore_from_snapshot()` **MUST** 将 batch / turns / total\_turns / cost\_usd 全部还原到 `Budget`，并将 `CheckpointRestore.summary` 写回 `Session.compaction_summary`（取代清空）。从未压缩的会话 `summary = None`，保持全量恢复。

- 分界后任务锚点可能为空（摘要点前 batch 内的最新 user 输入被摘要承接，ADR-052 决策 6 取舍），恢复逻辑 **MUST NOT** 据此视为 bug。

### 首轮 batch 自动标题（ADR-023）

- 持久化模式下，`run()` 收到首个非空 `user_input`（`start_batch()` 后 `budget.batch == 1`）时 **MUST** 触发一次标题生成：由大模型根据用户输入生成简洁标题，经 `ConversationContext::update_title()` 更新 `conversation.title`。

- 标题生成是**旁路动作**：**MUST NOT** 写 `messages` / `tool_executions`。

- 触发条件（三者同时满足）：`has_input == true`、持久化模式（`store.is_some()`）、`budget.batch == 1`；从第二个 batch 起不再触发，ask\_user 恢复（空输入）不触发。

- 标题生成 / 写入失败 **MUST** 仅 `warn!` 日志并跳过，**MUST NOT** 阻断主循环。

- 标题写入 DB 后 **MUST** 发一个 `Custom` 事件（`source = "title"`、`event_type = "title-updated"`、`payload = { "title": "..." }`），单条完整事件，**非三段式**（非 start/content/end 序列）。DB 写入失败时 **MUST NOT** 发事件。

***

## 2. 双模式运行

### 模式判定

运行模式由 `conversation_id: Option<i64>` 决定：

| 模式    | conversation\_id | store                       | DB 连接 | 适用场景          |
| ----- | ---------------- | --------------------------- | ----- | ------------- |
| 持久化模式 | `Some(id)`       | `Some(ConversationContext)` | 需要    | 产品级运行         |
| 纯内存模式 | `None`           | `None`                      | 不需要   | 测试 / CLI 快速验证 |

### 保证

- 纯内存模式下，所有 `store.save_*` / `store.update_*` 调用 **MUST** 被跳过。

- 同一套 LoopEngine 代码 **MUST** 能同时跑两种模式，不允许用条件编译或分支裁剪核心逻辑。

- 持久化模式下，agent 层 **MUST NOT** 直接操作 `tenant_id` / `user_id`，身份信息由 `ConversationContext` 一次性解析并缓存。

### 会话绑定 Agent 装配（ADR-032 / ADR-033）

持久化模式（`AgentSession::new_persistent`）启动时按 `conversation.agent_id` 决定装配，模型一律走数据库解析（ADR-033 决策 5，`model` 字符串 → `model_id` bigint）：

- **绑定 agent**（`conversation.agent_id = Some`）时，运行时 **MUST** 按绑定 agent 定义装配：

  - provider 由 `resolve_runtime_cfg` 选出 `model_id` → `agent::llm::resolve_llm_endpoint(db, model_id, private_key_pem)` 联表 `llm_models` ⋈ `llm_providers` 解密 api-key 得到端点，再经 `build_provider_from_endpoint` 构造（ADR-033）；技能按 `agent.skill` 绑定集、MCP 按 `agent.mcp` 绑定集装配（§12.3）；

  - base\_prompt **MUST** 在 MASTER 基础上追加 `agent.custom_system_prompt`；

  - 预算 **MUST** 在 `agent.max_turns` / `agent.max_cost_cny` 非 0 时以其为准，否则回退会话/全局默认。

  - **强约束**（ADR-032 决策 3 修订）：绑定 agent 但 `model_id` 为空（0）且 `conversation.model_id` 未显式非 0 → 装配期报错，**MUST NOT** 静默回退。

- **未绑定 agent**（`None`）时：租户全量 mcp/skill + MASTER base\_prompt + `conversation.model_id`→ 全局默认兜底。

- **模型优先级**（ADR-032 决策 3 修订 + ADR-033 决策 5/6）：**`conversation.model_id`（显式非 0，最高优先级，可覆盖绑定 agent）** > `agent.model_id`（绑定且非空）> `is_default`（`llm_models.is_default = true` 的兜底模型）。`resolve_llm_endpoint` 对 `model_id = Some(id)` 未命中 / 软删 → **Err**（不静默回退）；`None`（走兜底）时无默认模型 → **Err**（无兜底目标）。

- **归属门禁**（ADR-032 决策 1 修订）：绑定 agent 必须 `tenant_id == conversation.tenant_id`（agent 为租户级资产，**同租户任意用户可绑定/使用，不按 `owner_user_id` 隔离**，仅按租户隔离）——API 层建会话时校验（异租户创建失败）；运行时 resolver 复校验，不符则 **warn + 降级为未绑定**（保证会话可跑，仅空 model\_id 属产品过错升为 Err）。

- 绑定粒度：**创建对话时一次绑定**，该会话后续每轮 `/chat` 均使用该 agent（ADR-032 决策 1），不随输入变化。

- **读侧私钥装配**（ADR-033 决策 2/3）：worker/agent 在线链路把 `cfg.llm.private_key_pem` 注入 `resolve_llm_endpoint`——读侧唯一来源；缺私钥明确报错，不静默走 env（避免「DB 路径却用环境变量」的语义漂移）。

**纯内存 / CLI 模式（env 端点）**：`AgentSession::new_in_memory` / demo 走 `endpoint_from_env()`（读取 `LLM_BASE_URL` / `LLM_PROVIDER` / `LLM_API_KEY` / `LLM_MODEL`），不依赖 DB 与私钥；任一环境变量缺失 → 直接 `panic!`（用户明确要求「读不到直接 panic」，ADR-033）。

**TLS 跳过开关**（无副作用）：`tls_insecure` 落在运行时端点 `ResolvedLlmEndpoint`，`build_client` 据此决定是否跳过证书校验——

- DB 源：`[llm] tls-insecure = true`（配置文件，agent/worker 读侧），`resolve_llm_endpoint` 透传进端点；

- env 源：`LLM_TLS_INSECURE=1`（`1`/`true`，大小写不敏感），`endpoint_from_env` 读入端点。

开启时经 `with_reqwest` 注入 `danger_accept_invalid_certs(true)` 的 reqwest client（用于内网自建网关不受信任证书）；关闭时保持默认校验、走 genai 默认 client 路径。`reqwest` 依赖固定为 0.13（与 genai 对齐），关闭场景走 genai 默认 client 路径。

***

## 3. Tool 系统

### Tool trait 契约

每个工具 **MUST** 实现以下接口：

| 方法                | 返回类型                | 保证                                               |
| ----------------- | ------------------- | ------------------------------------------------ |
| `name()`          | `&str`              | 全局唯一标识，LLM 用此名称发起调用                              |
| `description()`   | `&str`              | 注入 LLM 的 system prompt                           |
| `schema()`        | `serde_json::Value` | 参数 JSON Schema                                   |
| `read_only()`     | `bool`              | 默认 `false`；`true` 获得并行 batch 调度                  |
| `is_terminal()`   | `bool`              | 默认 `false`；`true` 表示调用后 LoopEngine 终止循环          |
| `call(args, ctx)` | `ToolResult`        | 执行工具，失败时返回 `is_error = true`（不 panic / 不中断 loop） |

### 调度策略

LoopEngine 的 `dispatch_tools` **MUST** 按 `read_only()` 分两组执行：

| 分组                            | 执行方式                                 | 排序                       |
| ----------------------------- | ------------------------------------ | ------------------------ |
| 只读工具（`read_only() == true`）   | `futures::future::join_all` 并行 batch | 结果按原始 `tool_use_id` 顺序排序 |
| 有状态工具（`read_only() == false`） | 串行逐个执行                               | 结果按原始 `tool_use_id` 顺序排序 |

- 排序后 **MUST** 保证回传给 LLM 的结果顺序与 LLM 请求的 `tool_calls` 顺序一致。

### ToolRegistry 契约

| 行为                 | 保证                                                      |
| ------------------ | ------------------------------------------------------- |
| 注册（`register`）     | 重复 name 覆盖并 `warn!` 日志                                  |
| 查找（`get`）          | 按名称查找，未注册返回 `None`                                      |
| 工具规格（`tool_specs`） | 汇总全部工具的 `(name, description, schema)` 供 Provider 注入 LLM |

### 工具调用 comment 字段（ADR-045）

- 注入 LLM 的 `tool_specs` 中，除 `finish` / `ask_user` / `activate_skill` 外的工具，参数 schema **MUST** 包含 `comment`（`type: string`，说明本次调用意图 / 原因）。
- `comment` 为**软必填（soft-required）**：其 description **MUST** 以「必填」措辞要求模型填写（含"不要留空、不要空泛表述"约束），但 **MUST NOT** 加入 `required`。
- 执行层 **MUST NOT** 因 `comment` 缺失、为空或类型不符而拒绝调用、返回错误或中断 loop——该字段仅承载意图说明，不参与参数校验。
- schema 已自带同名 `comment` 属性时 **MUST** 保留其原语义，**MUST NOT** 覆盖。
- MCP 工具转发远端前 **MUST** 剥离平台注入的 `comment`；仅当远端 schema 声明同名 `comment` 属性时 **MUST** 原样透传。
- MCP 工具的提示词语义说明 **MUST** 跟随远端描述（`[MCP: {server}] {remote.description}`），**MUST NOT** 追加平台 comment 说明文案。
- `comment` 随调用参数进入工具审计（`ToolExecRecord.args`），用于排障与意图归因；MCP 场景剥离发生在转发前，审计留存的是 LLM 原始参数，comment 仍入库。

### ToolContext 身份注入

- `ToolContext` 的 `conversation_id` / `tenant_id` / `user_id` **MUST** 由 `Session::tool_context()` 自动填充。

- 工具实现者 **MUST NOT** 从外部参数获取身份信息。

- `conversation_id` 为 `None` 时，工具 **SHOULD** 跳过 DB 相关操作。

### 工具执行结果（ToolResult）

| 字段            | 语义                                                                             |
| ------------- | ------------------------------------------------------------------------------ |
| `tool_use_id` | 对应 LLM 分配的调用 ID                                                                |
| `content`     | 返回给 LLM 的文本内容                                                                  |
| `is_error`    | `true` = 可恢复错误，loop 继续运行让 agent 自我修正；`false` = 成功                              |
| `suspended`   | `false` = 正常结果；`true` = 挂起信号（**MUST NOT** 注入 tool\_result 消息，run 进入 `Waiting`） |

- 工具执行失败 **MUST** 返回 `ToolResult::error`（`is_error = true`），**MUST NOT** panic 或中断循环。

- 未知工具名 **MUST** 返回 `ToolResult::error("未知工具：xxx")`。

### 工具挂起信号

- 需要外部决策的工具（`ask_user`）**MUST** 返回 `ToolResult::suspend(...)`（`suspended = true`），**禁止**用"返回文本 + 直接结束"模拟。

- 挂起结果的 `content` 作为展示文本（如 `ask_user` 的提问），**MUST** 记录到 `Session.suspended_calls`，**MUST NOT** 作为 tool\_result 注入上下文回传 LLM。

- `finish` 仍为终止工具，**MUST NOT** 使用挂起信号。

- 纯内存模式（`conversation_id = None`）**MAY** 将挂起降级为直接返回文本；持久化模式 **MUST NOT** 降级。

***

## 4. Hook 引擎

### 拦截点

| 拦截点               | 时机                               | 返回值            | 能力                                                 |
| ----------------- | -------------------------------- | -------------- | -------------------------------------------------- |
| `BeforeInference` | 推理请求构造后、`provider.chat_stream` 前 | `HookDecision` | 修改 system prompt / 工具清单 / 请求参数（`InferenceRequest`） |
| `AfterInference`  | LLM 响应到达后                        | `()`           | 检查响应、修改 tool\_calls、请求终止                           |
| `PreToolUse`      | 工具执行前                            | `HookDecision` | 拦截 / 挂起 / 替换结果 / 修改参数 / 放行                         |
| `PostToolUse`     | 工具执行后                            | `()`（无返回）      | 审计 / 日志 / 后处理                                      |

### PreToolUse 决策合并规则

当多个 Hook 注册时，`HookEngine::pre_tool_use` **MUST** 收集全部决策后按以下优先级合并：

| 优先级    | 决策            | 行为                                     |
| ------ | ------------- | -------------------------------------- |
| 最高     | `Deny`（Block） | 拦截，**MUST NOT** 执行工具；取首个 Deny 的 reason |
| ↑      | `Suspend`     | 进入挂起流程（§1 `Suspended` / §3 挂起信号）       |
| <br /> | `SetResult`   | 跳过执行，直接使用给定结果                          |
| ↓      | `Modify`      | 以最后一个 Modify 的 `new_args` 为准           |
| 最低     | `Allow`       | 全部 Allow → 放行                          |

- 同优先级冲突 **MUST** 取首个决策并 `warn!` 日志（视为配置错误）。

### Hook 拦截行为

- `Deny` 时 **MUST NOT** 执行工具，**MUST** 返回 `ToolResult::error("工具被拦截：{reason}")`，`denied_by_hook` 记录为 `"pre_tool_use"`。

- `Suspend` 时 **MUST** 进入挂起流程（等同挂起信号，见 §3）。

- `SetResult` 时 **MUST NOT** 执行工具本体，**MUST** 直接使用给定结果构造 `ToolResult`。

- `Modify` 时 **MUST** 用 `new_args` 替换原始参数后正常执行。

- `Allow` 时正常执行。

### 工具路径解析（read\_file / write\_file / ls\_dir）

- 相对路径 **MUST** 自动拼接会话工作目录前缀（如 `data.json` → `{workspace}/data.json`）。

- workspace 前缀内的绝对路径 **MAY** 直接使用；其余绝对路径与 `../` 穿越 **MUST** 被拒绝。

### 内置 Hook

| Hook           | point        | 行为                                             |
| -------------- | ------------ | ---------------------------------------------- |
| `AuditHook`    | `PreToolUse` | 记录工具调用日志（`info!`），始终 `Allow`                   |
| `DoomLoopHook` | `PreToolUse` | 滑动窗口内检测相同 `(tool_name, args)` 重复次数超阈值 → `Deny` |

### 设计保证

- `HookEngine` 可以为空（默认），LoopEngine 照常工作。

- Hook **MUST NOT** 直接修改 LoopEngine 状态，只能通过返回 `HookDecision` 间接影响。

***

## 5. Session 与预算

### Session 职责

Session 是纯内存状态容器，**MUST NOT** 持有 DB 连接：

| 组件                    | 持有者                                       | 职责                                           |
| --------------------- | ----------------------------------------- | -------------------------------------------- |
| `Session`             | 调用方（`&mut Session` 传入 `run()`）            | 对话历史 + 预算追踪 + workspace 路径                   |
| `ConversationContext` | LoopEngine（`Option<ConversationContext>`） | DB 连接 + 缓存身份 + 全部持久化操作（唯一写入口 `checkpoint()`） |

### Run 状态与挂起

- `Session.run_status` **MUST** 取值 `Running` / `Waiting` / `Done`，由 LoopEngine 维护。

- `Session.suspended_calls` 记录挂起中的工具调用（`tool_use_id` / `tool_name` / `args`），**MUST** 随 checkpoint 持久化到 `agent_run_snapshots.state`。

- `run()` 开头（持久化模式）**MUST** 调用 `store.load_checkpoint()` 恢复 `Budget`（batch / turns / total\_turns / cost\_usd）、`run_status` 与消息窗口；`Waiting` 且存在未消费决策时，**MUST** 先消费决策并重放挂起调用，再进入 step loop（状态驱动恢复，无独立 ResumeInput 参数）。

### 循环语义（batch 批次，ADR-006）

- **batch 边界（唯一触发点，修订 2026-08-11）**：仅 `run()` 收到非空 `user_input` 时 **MUST** 开启新 batch（`start_batch()`：batch +1、turn 归 0）。ask\_user 挂起恢复（`run_status == Waiting`）**MUST NOT** 触发 batch 边界，恢复回放轮次继续在原 batch 内递增。

- batch 从 1 起（首次用户输入 = batch 1）；`Budget.batch = 0` 表示尚无输入。

- turn 为 **batch 内相对轮次**，从 0 起递增；`total_turns` 为会话级累计轮次（跨 batch 单调递增）。

- `start_batch()` **MUST** 在 checkpoint 恢复之后执行（先恢复快照值，再开启新批次，避免恢复值被错误累加）。

- `resume()` 自身不做计数，避免与 `run()` 双重触发。

### 概念层级对照（MAS ↔ AG-UI 协议）

MAS 内部的三层循环概念与 AG-UI 协议的三层生命周期**严格一一对应**，但命名不同，是历史 BUG 的常见根源（如误将 MAS turn 映射为 AG-UI run）。

| MAS 概念            | AG-UI 协议概念                                 | 层级语义                                             | wire 事件边界                                                   |
| ----------------- | ------------------------------------------ | ------------------------------------------------ | ----------------------------------------------------------- |
| `conversation_id` | `threadId`                                 | 会话级——跨多次输入共享同一会话上下文                              | 无（贯穿整个会话）                                                   |
| **batch**         | **run**                                    | 输入级——一次用户输入的完整处理（含多轮工具调用循环）                      | `RUN_STARTED` … `RUN_FINISHED` / `RUN_ERROR`（一个 batch 一对边界） |
| **turn**          | **step**（`STEP_STARTED` / `STEP_FINISHED`） | 推理级——batch 内的一轮 LLM 推理（reason → tool → feedback） | 可选；当前未发 STEP\_\*，多轮 turn 的事件直接在 run 内平铺                     |

> **关键约束**：AG-UI 的 "run" = MAS 的 "batch"，**不是** MAS 的 "turn"。一个 batch 内可能经历多次 turn（tool\_use 循环），但整个 batch 只发一次 `RUN_STARTED` + 一次 `RUN_FINISHED`。误将每个 turn 当作独立 run（发多对 `RUN_STARTED` / `RUN_FINISHED`）会导致前端报 "run still active" 错误或 SSE 提前关闭。
>
> 未来如需给前端更细粒度的进度展示，可映射 MAS turn → AG-UI `STEP_STARTED` / `STEP_FINISHED`（协议中可选，当前未实现不违规）。

### Budget 预算追踪

| 字段             | 语义                                  | 熔断条件                                             |
| -------------- | ----------------------------------- | ------------------------------------------------ |
| `batch`        | 当前批次号（从 1 起；0 = 尚无输入）               | -                                                |
| `turns`        | batch 内相对轮次（每次 `start_batch` 归零）    | `max_turns > 0 && turns >= max_turns`            |
| `total_turns`  | 会话级累计轮次（跨 batch 单调递增，checkpoint 投影） | -                                                |
| `cost_cny`     | 已消耗成本（元，四舍五入到 4 位小数，ADR-063 精度口径）          | `max_cost_cny > 0.0 && cost_cny >= max_cost_cny` |
| `max_turns`    | 轮次上限（按 batch 内相对轮次生效，每批次独立配额）       | `0` = 无限制                                        |
| `max_cost_cny` | 成本上限（元）                              | `0.0` = 无限制                                      |

- 预算检查在每轮 REASON 之后、DISPATCH 之前执行（CAP 阶段）。

- 预算耗尽 **MUST** 立即返回 `LoopOutcome::BudgetExhausted`，**MUST NOT** 继续执行工具调度；返回的 `turns` 为 batch 内相对轮次。

### Workspace 隔离

| 模式    | workspace 路径                               | 创建时机                                 |
| ----- | ------------------------------------------ | ------------------------------------ |
| 持久化模式 | `{workspace_root}/conv-{conversation_id}/` | `session.ensure_workspace()` 调用时自动创建 |
| 纯内存模式 | `{workspace_root}/tmp-{session_id}/`       | 同上                                   |

- 不同 conversation 的文件 **MUST** 物理隔离，工具的路径操作 **MUST** 以 workspace 为根做边界检查。

***

## 6. Provider 适配

### LlmProvider trait

| 方法              | 输入                                                              | 输出                 | 保证                                |
| --------------- | --------------------------------------------------------------- | ------------------ | --------------------------------- |
| `chat()`        | `&ConversationHistory` + `&[ToolSpec]`                          | `ProviderResponse` | 完整响应（非流式）                         |
| `chat_stream()` | `&ConversationHistory` + `&[ToolSpec]` + `&dyn StreamEventSink` | `ProviderResponse` | 流式消费 chunk 经 sink 发布事件，流结束后返回完整响应 |

- LoopEngine 使用 `chat_stream()` 进行推理——与 `chat()` 行为一致，返回完整的 `ProviderResponse` 后才做决策。

- `chat_stream()` 有默认实现（退化为 `chat()`），不支持流式的 Provider 或测试 Mock 无需额外编码。

- 流式事件经 `StreamEventSink` 发布，但 **MUST NOT** 影响循环决策——事件只是 UX 优化。

### StreamEventSink trait

| 方法                       | 语义                                             |
| ------------------------ | ---------------------------------------------- |
| `emit(event)`            | 发布一个 `AgentStreamEvent`，失败返回 Err（调用方 warn 不中断） |
| `set_coord(batch, turn)` | 更新当前推理坐标（批次 + batch 内轮次，LoopEngine 每轮推理前调用）    |

两种实现：

- `RedisStreamSink`：发布到 redis pub/sub（持久化模式）

- `NoopSink`：丢弃所有事件（纯内存模式 / 测试）

### 流式事件类型（AgentStreamEvent）

采用 start / delta / end 生命周期模式，每组共享 `message_id`：

|  生命周期 |             text（通用载体）            |              reason（推理）             |               tool（工具调用）              |
| :---: | :-------------------------------: | :---------------------------------: | :-----------------------------------: |
| start |  `TextStart { message_id, meta }` |     `ReasonStart { message_id }`    | `ToolStart { message_id, tool_name }` |
| delta | `TextDelta { message_id, delta }` | `ReasonDelta { message_id, delta }` |   `ToolDelta { message_id, delta }`   |
|  end  |  `TextEnd { message_id, whole }`  |      `ReasonEnd { message_id }`     |        `ToolEnd { message_id }`       |

外加流级别事件（无 message\_id）：`StreamStart` / `StreamEnd { stop_reason }` / `StreamError { error }`。
外加自定义产物事件：`Custom { source, event_type, payload }`（翻译为 AG-UI RAW）。

- `message_id`：text/reason 用 UUID，tool 用 `tool_call_id`。

- `meta`：TextStart 的可选信封头，当前始终 `None`，后续扩展占位。

- `whole`：TextEnd 的完整文本，从聚合结果填充。

#### 产物事件约定（ADR-028，ADR-034 修订 + workspace walker 解耦）

- **新机制（生效中，ADR-034 修订 + ADR-037 解耦 write_file 绑定）**：产物工具（`write_file` / `edit_file` 等）**不再即时登记产物**（移除 `produces_artifact()` 声明与工具内登记逻辑）。改为 LoopEngine **每批 batch 结束**时执行 **workspace walker**：递归扫描会话工作目录（排除 `.agents` 子目录）下的白名单文件，与当前 `conversation.artifacts` 基线比对后**统一派发**产物事件与消息。按路径是否 **首次登记** 区分事件类型：

  - **首次登记**：`event_type = "artifact-file-written"`、`payload = { path, suffix, size }`；

  - **覆盖登记**（该 path 此前已登记，本次扫描发现文件 size 变化）：`event_type = "artifact-updated"`，payload 与前者同构（`{ path, suffix, size }`），前端据此**不新增**产物卡片、按 `path` 原地更新。
    （`path` 为 workspace 相对路径，与 artifact 消息 / `conversations.artifacts` 元素同源，不存 URL，前端拼 media URL，ADR-028 决策 3 + Q3 + ADR-034 决策 2；
    `suffix` 取自路径扩展名小写，`size` 取自磁盘实际字节数经智能单位换算）。
    经 Custom → RAW 通道翻译为 `RAW { event: { type: "artifact-file-written"|"artifact-updated", path, suffix, size }, source: "artifact" }`，
    与旧 ArtifactSink DSL 三段式事件在 `event_type` 与载荷上天然区分（前端按 `source + event_type` 路由）。

- **walker 语义（ADR-037）**：
  - 扫描范围：工作目录全量递归，**排除 `.agents` 子目录**（绑定技能沙箱等系统文件不计产物）与 **`uploads/` 子目录**（用户经 POST /upload 上传的输入材料，非 agent 产物，ADR-053 决策 7）。
  - 类型白名单用 `is_allowed_display_artifact_extension`（展示侧，**排除 ts/tsx/js/py/pyc 脚本类**，ADR-044；ADR-043 迁入 `shared/policy/artifact.rs`）——脚本类可写但**不作为产物展示**给用户。
  - 基线加载：从 `conversations.artifacts` 反序列化（`load_artifacts`）作为比对基准；比对按 `path` 精确匹配，`size` 变化即视为「更新」。
  - 派发粒度：**每个变更文件对应一条产物消息 + 一条 RAW 事件**（坐标为当前 `(batch, turn)`；`turn` 取 batch 内已消耗轮次投影）。
  - 落盘（持久化模式）经 `store::persist_artifact_batch` **单事务**：产物消息 INSERT + `conversations.artifacts` 全量覆盖，与 checkpoint 相互独立、互不干扰。
  - 无变更时（文件未新增、size 未变）**MUST NOT** 派发任何事件/消息/落盘。

- **旧机制（已废弃，ADR-028 取代 ADR-013）**：ArtifactSink DSL 三段式产物事件（start/content/end）
  不再发出——agent 启动不再装配 ArtifactSink 装饰器（直连 RedisStreamSink）；代码与
  `agent_artifact_rules` 数据保留供回退。

### Redis pub/sub channel 命名

- Channel 规则：`agent:stream:{conversation_id}`

- 事件经 `RedisStreamSink` 翻译为 **AG-UI wire 事件**（`AguiEnvelope`：AG-UI 事件 + 扩展字段 sequence / sessionId / turn）后序列化为扁平 JSON 发布，一条 PUBLISH = 一个 AG-UI 事件 JSON（ADR-007）。

- `sequence` 为全局递增序号（redis 乱序兜底排序）；`sessionId` 为运行时 session ID；`turn` 为 batch 内相对轮次（ADR-006 坐标）。`batch` 不再出现在 wire 载荷中（内部坐标，消费端不依赖）。

- emit 失败 **MUST** 仅 warn 日志，不中断 loop。

### AG-UI wire 事件映射（ADR-007）

内部语义事件（`AgentStreamEvent`）经 sink 翻译为 AG-UI 事件，映射表：

> **AG-UI run 生命周期 = 整个 loop 执行**（从首个 StreamStart 到末轮 StreamEnd），不是每轮 LLM 调用。一个 loop 内仅发一次 RUN\_STARTED + 一次 RUN\_FINISHED/RUN\_ERROR。

| 内部事件                                                               | AG-UI 事件                                                                      | 处理说明                                                                                                                                                                                                                                                                                                                     |
| ------------------------------------------------------------------ | ----------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `StreamStart`（首轮，run\_id 为空）                                       | `RUN_STARTED { threadId, runId, parentRunId? }`                               | threadId = conversation\_id 十进制串；runId = `run_{uuid}`，每个 loop 一个；parentRunId 恒为 None（血缘指针预留）                                                                                                                                                                                                                             |
| `StreamStart`（后续轮，run\_id 非空）                                      | 抑制（不产事件）                                                                      | 同一 run 内不发重复 RUN\_STARTED；tool\_use 循环继续                                                                                                                                                                                                                                                                                 |
| `TextStart { message_id, meta }`                                   | `TEXT_MESSAGE_START { messageId, role: "assistant" }`                         | meta 丢弃（当前恒 None）                                                                                                                                                                                                                                                                                                        |
| `TextDelta { message_id, delta }`                                  | `TEXT_MESSAGE_CONTENT { messageId, delta }`                                   | delta 原样                                                                                                                                                                                                                                                                                                                 |
| `TextEnd { message_id, whole }`                                    | `TEXT_MESSAGE_END { messageId }`                                              | whole 不发布（客户端自聚合）                                                                                                                                                                                                                                                                                                        |
| `ReasonStart { message_id }`                                       | `REASONING_MESSAGE_START { messageId, role: "reasoning" }`                    | role 固定                                                                                                                                                                                                                                                                                                                  |
| `ReasonDelta { message_id, delta }`                                | `REASONING_MESSAGE_CONTENT { messageId, delta }`                              | delta 原样                                                                                                                                                                                                                                                                                                                 |
| `ReasonEnd { message_id }`                                         | `REASONING_MESSAGE_END { messageId }`                                         | —                                                                                                                                                                                                                                                                                                                        |
| `ToolStart { message_id, tool_name }`                              | `TOOL_CALL_START { toolCallId, toolCallName }`                                | toolCallId = message\_id                                                                                                                                                                                                                                                                                                 |
| `ToolDelta { message_id, delta }`                                  | `TOOL_CALL_ARGS { toolCallId, delta }`                                        | JSON 片段原样，不聚合                                                                                                                                                                                                                                                                                                            |
| `ToolEnd { message_id }`                                           | `TOOL_CALL_END { toolCallId }`                                                | —                                                                                                                                                                                                                                                                                                                        |
| `StreamEnd { stop_reason }`（tool\_use）                             | 抑制（不产事件）                                                                      | loop 继续，run 仍 active                                                                                                                                                                                                                                                                                                     |
| `StreamEnd { stop_reason }`（非 tool\_use，run\_id 非空）                | `RUN_FINISHED { threadId, runId, outcome: { type: "success" }, stopReason? }` | 发送后清空 run\_id；stopReason 为扩展字段。取值：`end_turn`（正常完成）/ `max_tokens` 等 / **`"stopped"`（ADR-025 协作式停止——outcome 恒为 success，停止表达走 stopReason）**                                                                                                                                                                                 |
| `StreamEnd { stop_reason }`（run\_id 已空）                            | 抑制（不产事件）                                                                      | RUN\_FINISHED 已发送（防重复）或 run 从未启动                                                                                                                                                                                                                                                                                         |
| `StreamError { error }`                                            | `RUN_ERROR { message, code? }`                                                | 官方 schema 无 threadId/runId；发布后 run 状态清空                                                                                                                                                                                                                                                                                  |
| `Custom { source, event_type, payload }`                           | `RAW { event: { type: event_type, ...payload }, source }`                     | 通用自定义通道（ADR-023 修订）：`source` 由产出方指定（产物事件 = `"artifact"`（ADR-028 决策 3），标题更新 = `"title"`，gateway 订阅就绪 = `"gateway"`（ADR-026，见 api-contract.md §5））；event 合并 type + payload 字段。产物单发事件示例：`RAW { event: { type: "artifact-file-written", path: "data.json", suffix: "json", size: "1B" }, source: "artifact" }`（ADR-028 决策 3） |
| **（Phase 2 已实现）** `Suspended { suspended_calls }`                  | `RUN_FINISHED { outcome: { type: "interrupt", interrupts: [...] } }`          | 挂起时发 `Suspended` 事件（而非 `StreamEnd`）；`SuspendedCall` 转换为 `SuspendedCallData`（shared 层 DTO）；sink 清空 run\_id（总纲 P2-01）。Interrupt 按 AG-UI 官方 Reason taxonomy 分类：ask\_user→`input_required`（不设 toolCallId，按 type 生成 responseSchema）；其他工具→`tool_call`（toolCallId must be set）                                                  |
| **（Phase 2 已实现）** `ToolResult { tool_call_id, content, is_error }` | `TOOL_CALL_RESULT { messageId, toolCallId, content, role? }`                  | dispatch\_tools FEEDBACK 阶段经 sink 发布截断后结果（总纲 P2-02）                                                                                                                                                                                                                                                                      |
| **（Phase 2 协议位保留，ADR-018 已停发）** `MessagesSnapshot { messages }`    | `MESSAGES_SNAPSHOT { messages }`                                              | 协议位保留但不再发送：旧实现只提取 Text 块，丢失 ToolUse/Reasoning/ToolResult，与实际对话不符（ADR-018）。未来如需重新启用须覆盖全部 ContentBlock 类型                                                                                                                                                                                                                  |

契约规则：

- `RUN_STARTED` 与 `RUN_FINISHED` / `RUN_ERROR` 是每个 loop 的必发边界；`RUN_ERROR` 后不再有更多事件。`run()` 在 `run_core` 之前显式 `emit(StreamStart)` 确保 `RUN_STARTED` 是 agent 发布到 redis 通道的首事件（Suspended 等后续事件均在其后）；客户端 SSE 流首条 data 可能为 gateway 注入的订阅就绪 RAW 事件（ADR-026，先于任何 run 事件到达且不携带扩展字段，见 api-contract.md §5）；`run_core` 返回 `Err` 时 `run()` 统一 catch → 补发 `StreamError` + 持久化 `failed`，确保流闭环。

- tool\_use 轮次的 `StreamEnd` 被抑制（不发 `RUN_FINISHED`），loop 继续下一轮推理。Loop 引擎在 `run()` 返回后补发一次 `StreamEnd`（sink 内置去重：run\_id 已空时抑制），确保所有结束路径都产出终态事件。

- run 状态（`run_id`）仅存在于 sink 内存：首轮 `StreamStart` 分配、`StreamEnd`(非 tool\_use) 清空、`StreamError` 后由 sink 清空整个 `RunState`。进程崩溃后下一次 `run()` 自然重建（redis 无状态）。

- wire 载荷含自定义扩展字段（sequence / sessionId / turn / stopReason），AG-UI `BaseEventSchema` 为 `passthrough`，官方 SDK 宽松兼容。**例外**：gateway 注入的订阅就绪 RAW 事件（ADR-026）不携带扩展字段——它是订阅通道首事件（先于任何 run 事件），消费端按到达顺序处理即可，见 api-contract.md §5。

- 事件 type 使用非弃用事件（REASONING\_\* 而非 THINKING\_\*）。

### Phase 2 范围与不做声明（ADR-007 修订）

Phase 2 能力范围与事件变体不做决策的唯一索引为 `docs/design/ag-ui-phase2-总纲设计.md`。

- **Phase 2 纳入（4 项，ADR-018 后 3 项实际启用）**：Interrupt/Resume（P2-01）、TOOL\_CALL\_RESULT（P2-02）、STATE\_SNAPSHOT/DELTA（P2-03）、MESSAGES\_SNAPSHOT（P2-04，协议位保留但已停发）。

- **明确不做（12 个事件变体 + protobuf 出口）**：STEP\_*、CHUNK 便捷事件（3 种）、REASONING\_START/END、REASONING\_ENCRYPTED\_VALUE、ACTIVITY\_*、CUSTOM、META\_EVENT、protobuf 出口——不做理由见总纲 §五。

- `RUN_FINISHED` 当前仅 `outcome: success`；interrupt 变体（P2-01）实现后将扩展为 `outcome: { type: "interrupt", interrupts: [...] }`。

### ArtifactSink 产物流拦截（ADR-013）——**已废弃（ADR-028，2026-08-16）**

> **状态：已废弃**。ADR-028 取代 ADR-013：agent 启动**不再装配** ArtifactSink 装饰器
> （`build_persistent_engine` / `AgentSession::new_persistent` 直连 RedisStreamSink），旧 DSL
> 三段式产物事件**不再发出**；代码与 `agent_artifact_rules` 表数据**保留不删**（可回退）。
> 产物传输改走：media 路由 + 单发 `artifact-file-written` 事件（见「产物事件约定（ADR-028）」）。

原机制行为（历史记录，仅供参考）：

持久化模式下，若 tenant 配置了 `agent_artifact_rules` 规则，RedisStreamSink 会被 ArtifactSink 装饰器包装：

- **装饰器模式**：ArtifactSink 包装 RedisStreamSink（inner），主流原样透传，旁路通过 mpsc channel 异步处理。redis 发布出口仍只有 inner sink。

- **不阻塞主流**：emit 只多一个 `sender.send()`（非阻塞），旁路的 JSON 增量解析、状态机全在独立 tokio task 里跑。

- **DSL 驱动**：规则从 DB 按 tenant\_id 加载（启动时一次），匹配 `tool_name` + `args` 键值，输出自定义事件前缀 + 流式字段。

- **保守匹配**：ToolStart 入跟踪列表（Pending）→ ToolDelta 累积 20 次才尝试解析 → args 匹配则进入 Active 状态发 start → 后续 delta 提取 stream\_field 增量发 content → ToolEnd 解压完整 args 发 end。

- **独立 artifact\_id**：匹配成功后分配独立 UUID（`artifact_{uuid}`），不复用 tool\_call\_id。

- **source 固定** **`"artifact"`**：产物 RAW 事件的 source 字段固定为 `"artifact"`（本链路专用）。

- **规则为空不装配**：tenant 无规则时 RedisStreamSink 直接使用，零开销。

- **规则加载失败降级**：DB 查询失败时 warn 并降级为 RedisStreamSink（不阻断 agent 启动）。

### StopReason 枚举

| 变体              | 语义             | LoopEngine 行为        |
| --------------- | -------------- | -------------------- |
| `EndTurn`       | 模型主动结束（最终文本回答） | 返回 `Completed`       |
| `ToolUse`       | 模型请求调用工具       | 进入 DISPATCH          |
| `MaxTokens`     | 达到最大 token 数   | 返回 `Completed`（视为完成） |
| `Other(String)` | provider 特定原因  | 返回 `Completed`（视为完成） |

### 成本计算

- 成本按 ADR-063 人民币唯一口径计算：Provider 层只回传 `prompt_tokens` / `completion_tokens`，**不再**回传美元成本（`cost_usd` 字段已退役）。

- 落库时按 `model_name` 查 `llm_models` 取**当时**单价快照（元/M），由 `save_usage` 计算 `cost_cny = (input_tokens / 1M) * input_price + (output_tokens / 1M) * output_price`，四舍五入到 4 位小数（ADR-063 精度口径）。

- 查不到 / 未定价 **MUST** 按 `0.0` 单价结算（成本 0.0）；查价失败仅 `warn!` 不阻断推理——计费是旁路观测。

- 查价按 `model_name` 精确匹配 `llm_models`（软删过滤）；模型未登记 / 未定价 / 查价失败时单价快照按 `0.0` 落库。

> 价格维护：由超级管理员经 gateway `/llm` 模型 CRUD 配置单价（元/M，ADR-063），不再使用代码内静态美元价格表（已随 ADR-063 修订退役）。

***

## 7. 持久化策略（checkpoint 唯一写入口）

### 写入口

- 运行时对 DB 的一切写入 **MUST** 经 `ConversationContext::checkpoint(delta)` 唯一入口（对齐 `coding-rule.md` §10.1）。

- `CheckpointDelta` 包含：本轮新增消息（(消息, batch, turn) 三元组）、工具执行审计、run 状态投影（status / **batch** / turn（batch 内相对）/ **total\_turns**（会话累计）/ cost\_cny / state）、压缩摘要（`summary`，仅压缩当轮 `Some`）。产物不随 checkpoint 写（ADR-037：产物由 batch 末 workspace walker 单独落盘）。

- `checkpoint()` **MUST** 在单个 DB 事务内提交：消息 + 审计 + `agent_run_snapshots` 快照 + `chat_conversations` 状态 +（压缩当轮）`chat_compaction_summaries`；任一失败 **MUST** 整体回滚。（`chat_conversations.artifacts` 不再由 checkpoint 维护，改由 walker 的 `persist_artifact_batch` 单事务全量覆盖，ADR-037。）

- `chat_conversations.total_turns` **MUST** 始终写会话级累计值（`Budget.total_turns`），语义不随 turn 归零变化。

- `chat_conversations.artifacts` **MUST** 始终按唯一 `path` 组织（前端始终按 `path` 渲染产物卡片）。walker 落盘（`persist_artifact_batch`）为**全量覆盖**语义：以扫描合并后的 `Vec<{path, suffix, size}>` 整体替换 `conversations.artifacts` 数组，天然满足按 `path` 去重、无并发丢失更新（agent 对同一 conversation 串行运行，ADR-037 修订 ADR-034）。

### 持久化时机（持久化模式）

| 事件         | 持久化动作                          | 失败行为                 |
| ---------- | ------------------------------ | -------------------- |
| run 开始恢复   | `load_checkpoint()`（快照 + 消息窗口） | `?` 向上传播（中断）         |
| POST /chat  | 用户消息与 job **同事务**即时落盘（ADR-048） | `?` 向上传播（整体回滚）       |
| 每轮 StepEnd | `checkpoint(delta)`（单事务）       | `?` 向上传播（中断，数据完整性优先） |
| run 结束     | 最终状态并入最后一次 checkpoint          | `?` 向上传播（中断）         |

### 用户消息即时落盘（ADR-048）

- **POST /chat 即时保存**：网关受理 `run` 请求且 `input_text` 非空时，用户消息与 `agent_run_jobs` 入队**同一事务**提交——任一失败整体回滚，前端收到 5xx 可安全重试，不会出现「job 已入队但消息丢失」。
- **坐标**：用户消息 `batch = run_snapshot.batch + 1`（无快照 → 1）、`turn = None`，与 `start_batch()` 后的 batch 一致；不写 run 快照（快照仍由 checkpoint 维护）。
- **LoopEngine 幂等兜底**：POST 落盘的消息经 `load_checkpoint()` 恢复进历史；LoopEngine 检测到历史最后一条 user 消息文本与 `effective_input` 相同（持久化模式）时 **MUST NOT** 重复 `append` / seed——由 `checkpoint()` 落盘。非 POST 路径（直接调 `run()`，如 repl / 测试）保持旧行为：seed 后经首轮 checkpoint / 安全点兜底落盘，消息不丢。
- **resume 不落盘**：resume 不新增用户消息，仅 run 模式即时落盘。
- 用户消息落盘不违反 §10.1 唯一写入口红线：该红线约束 LoopEngine 循环体内写入口，网关受理落盘属 Job 入队事务的一部分。

### 挂起恢复持久化

- 挂起调用列表随 checkpoint 写入 `agent_run_snapshots.state`（`{"suspended_calls": [...]}`）。

- 恢复决策写入 `agent_resume_decisions`（`resume` / `cancel` + 模式 + 值）；恢复流程消费（软删）决策并重放挂起调用（见 §1）。

### 错误传播分层

| 错误类型               | 传播方式                                   | 理由               |
| ------------------ | -------------------------------------- | ---------------- |
| Provider 调用失败（网络等） | `?` 向上传播                               | 不可恢复的基础设施错误      |
| 消息落盘失败             | `?` 向上传播                               | 数据完整性优先，消息丢失不可接受 |
| 审计写入失败             | `warn!` 日志                             | 可观测性降级，不影响主流程    |
| 工具执行失败             | `ToolResult::error`（`is_error = true`） | agent 自我修正       |

### ConversationContext 身份解析

- `ConversationContext::new(db, conv_id)` **MUST** 一次性查询 conversation 记录，缓存 `tenant_id` 和 `user_id`。

- 后续所有持久化操作 **MUST** 复用缓存身份，**MUST NOT** 重复查询。

- 不同操作对身份的依赖：`save_msg` / `save_tool_execution` 只需 `tenant_id`；`save_memory` 还需 `user_id`。

- usage 计费记录（ADR-061）：`save_usage` **MUST** 由 LoopEngine 在推理后安全点对**有 usage 捕获的响应**调用（每次推理一行）；落库失败 **MUST** `warn!` 不阻断推理闭环（计费是旁路观测，对齐上表「审计写入失败」语义）；取消 / 失败路径无 usage 捕获，**MUST NOT** 伪造 0 值行。

### 工具执行审计截断

- `args` JSON **MUST** 截断到 4KB。

- `result_summary` 文本 **MUST** 截断到 4KB（在 UTF-8 字符边界处截断）。

- 截断后 **MUST** 追加 `...(truncated)` 标记。

***

## 8. 脚本沙箱安全

### 安全保证

- 沙箱是 `run_script` 工具的 **固有属性**，**不可选、不可绕过**。

- LLM 调用 `run_script` 时只提供 `file_path`（workspace 内已存在的 `.ts` / `.tsx` / `.js` 脚本相对路径），脚本执行 **MUST** 走 Deno 沙箱；脚本须先经 `write_file` 落盘，失败可用 `edit_file` 定点修补（ADR-038）。

- 不存在"不开沙箱直接跑"的选项——这是工具内部硬编码行为，不是 LLM 可配置的参数。

### 两道安全防线

| 防线     | 实现                    | 拦截内容                                                                         |
| ------ | --------------------- | ---------------------------------------------------------------------------- |
| 依赖白名单  | `DependencyAllowlist` | 只允许 `jsr:@std/*` 标准库前缀 + 白名单三方库 + **以 `./` 开头的 workspace 本地相对导入**；其他被拒绝（本地导入的路径边界由静态安全校验兜底）                                        |
| 静态安全校验 | `ScriptValidator`     | 禁止 `Deno.exit` / `Deno.env` / `eval` / `import()` 等危险 API；文件读写限 workspace 目录 |
| 运行时权限  | Deno CLI flags        | `--allow-read/write=<workspace>` + `--allow-net` + `--no-prompt` + 内存上限      |

### 执行约束

| 约束   | 保证                                                                                                          |
| ---- | ----------------------------------------------------------------------------------------------------------- |
| 文件读写 | **MUST** 限制在 `ctx.workspace` 目录内，路径穿越（`../`）**MUST** 被阻止。进程 CWD **MUST** 设为 workspace（相对路径 = workspace 内路径） |
| 网络访问 | 允许任意网络访问（`--allow-net`），支持 `fetch` 爬虫场景；但 **MUST NOT** 开启端口监听（`Deno.listen`/`Deno.serve`）                   |
| 模块下载 | 允许运行时下载白名单内依赖（`jsr:@std/*` + 白名单三方库）；`--cached-only` 已移除                                                    |
| 环境变量 | **MUST NOT** 访问宿主环境变量                                                                                       |
| 进程退出 | **MUST NOT** 调用 `Deno.exit()`                                                                               |
| 动态执行 | **MUST NOT** 使用 `eval` / `new Function` / 动态 `import()`                                                     |

### workspace 路径安全

- `read_file` / `write_file` / `edit_file` / `ls_dir` / `delete_file` / `run_script` / `run_python_script` 工具的路径操作 **MUST** 以 `ctx.workspace` 为根。

- `delete_file` 的符号链接处理 **MUST** 采用「只删链接本身、不跟随目标」（`symlink_metadata` 判定）；workspace 根目录与 `{workspace}/.agents/**` **MUST NOT** 可删（ADR-060）。

- `run_script` 的 `file_path` **MUST** 接受 workspace 内的 `.ts` / `.tsx` / `.js` 脚本（相对路径或 workspace 内绝对路径），**MUST** 拒绝其他扩展名，并在读取文件前完成路径边界校验；文件内容读取后才执行静态安全校验（ADR-038）。

- 路径安全检查 **MUST** 使用词法分析（逐组件跟踪深度），阻止 `../` 目录穿越。

- 符号链接 **SHOULD** 被拒绝或解析后重新验证。

***

## 9. 内置工具集

### 工具清单

| 工具                 | 模块      | `read_only` | `is_terminal` | 安全约束                                                                                                                                                                                                                                     |
| ------------------ | ------- | :---------: | :-----------: | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `run_script`       | script  |      ✗      |     <br />    | Deno 沙箱 + 依赖白名单 + 静态校验；收 `file_path` 运行 workspace 内 `.ts`/`.tsx` 脚本，路径读取前校验、内容读取后校验（ADR-038）；输出截断与落盘见"工具输出截断与落盘"                                                                                                                                          |
| `run_python_script` | python |      ✗      |     <br />    | uv venv 沙箱 + 静态校验 + setrlimit；收 `file_path` 运行 workspace 内 `.py` 脚本；输出截断与落盘见"工具输出截断与落盘"（ADR-041 / ADR-055）                                                                                                                                              |
| `read_file`        | data    |      ✓      |     <br />    | 路径限制在 workspace 内，相对路径自动拼接（不限文件类型）；按行分页：`offset`（起始行，1-based，默认 1）+ `limit`（最多行数，默认 2000、上限 5000），行号口径与 `edit_file` 的 `start_line`/`end_line` 一致；**MUST NOT** 再以固定字节阈值（原 10KB）丢弃超限文件内容，常规体量由行分页控制、单行超长由字节安全阀（`agent.tool-output-max-bytes`）兜底；任一次被截断的返回 **MUST** 给出已返回行区间、文件总行数与续读 `offset`（ADR-054） |
| `write_file`       | data    |      ✗      |     <br />    | 路径限制在 workspace 内，相对路径自动拼接；仅允许 `ALLOWED_ARTIFACT_EXTENSIONS`（md / json / html / ts / tsx / js / svg / pptx / py / pyc / ppt / xlsx / xls / pdf / docx / doc / csv）文件类型，提示词与报错文案由该清单拼接生成（ADR-043）；**不即时登记产物**——落盘后由 batch 末 workspace walker 统一扫描派发（ADR-037 解耦，移除 `produces_artifact()` 绑定）                                                                      |
| `edit_file`        | data    |      ✗      |     <br />    | 精准编辑 workspace 内已有文件（白名单与 write\_file 同一套 `ALLOWED_ARTIFACT_EXTENSIONS`，ADR-043）；两种互斥模式：① 查找替换（`old` 必须命中否则报错，`replace_all` 控制全替换/仅首个）；② 行区间替换（`start_line`/`end_line` 1-based 含端点，`new` 可为多行、空串即删行）；**不即时登记产物**，size 变化由 batch 末 walker 判定为 `artifact-updated`（ADR-037） |
| `ls_dir`           | data    |      ✓      |     <br />    | 目录树（默认深度 2，最大 5）；路径限制在 workspace 内                                                                                                                                                                                                       |
| `delete_file`      | data    |      ✗      |     <br />    | 删除 workspace 内的文件/目录（不可恢复）；**MUST** 仅删单个文件，删目录 **MUST** 显式 `recursive=true`；workspace 根目录与 `{workspace}/.agents/**` **MUST NOT** 可删；符号链接 **MUST** 只删链接本身（`symlink_metadata`，不跟随目标）；目标不存在 **MUST** 返回错误；**不即时登记产物**（沿用 batch 末 walker，不新增删除事件）（ADR-060） |
| `http_request`     | http    |      ✗      |     <br />    | 域名白名单（支持子域名后缀匹配）                                                                                                                                                                                                                         |
| `web_structure`    | web     |      ✓      |     <br />    | 抓取 URL 返回 DOM 结构摘要（Markdown），不返回正文；输出截断与落盘见"工具输出截断与落盘"                                                                                                                                                                          |
| `web_fetch`        | web     |      ✓      |     <br />    | 抓取 URL，HTML → Markdown 压缩（200KB 上限，超限引导）                                                                                                                                                                                                 |
| `web_search`       | web     |      ✓      |     <br />    | 调用自托管 SearXNG 元搜索 API（未配置后端时降级报错）                                                                                                                                                                                                        |
| `memory_read`      | memory  |      ✓      |     <br />    | 按 `tenant_id` + `user_id` scope；持久化模式注入 DB（mem\_hot），纯内存模式降级为空读                                                                                                                                                                          |
| `memory_write`     | memory  |      ✗      |     <br />    | 按 `tenant_id` + `user_id` scope；持久化模式注入 DB（mem\_hot），纯内存模式跳过写入                                                                                                                                                                           |
| `finish`           | control |      ✗      |       ✓       | 终止循环；summary 物化为独立 assistant text 消息并走 TEXT\_MESSAGE 三段式事件                                                                                                                                                                               |
| `ask_user`         | control |      ✗      |       ✗       | 挂起循环，等待用户决策（见"工具挂起信号"）                                                                                                                                                                                                                   |
| `activate_skill`   | skill   |      ✓      |     <br />    | catalog 非空时注册；`name` 参数 schema 用 enum 枚举全部技能名（防幻觉）；激活幂等只读                                                                                                                                                                                |
| `kb_search`        | kb_search |      ✓      |     <br />    | 知识库检索（ADR-064）；**条件注册**：仅 `[kb] enable = true` 且该 agent 存在已关联并启用的知识库时装配（门禁第 1 层：未关联则工具不可见）；参数不暴露 `kb_id`——检索范围恒为装配时白名单；每次调用经 `KbService` 以 `agent_kb_bindings` 白名单校验（门禁第 2 层），检索 SQL 恒带 `kb_id = ANY(白名单)` + `tenant_id` 过滤（门禁第 3 层）；检索为混合形态（ADR-065）：向量 + 关键词双通道各 recall-n 召回 → RRF(k=60) 融合 → 可选 rerank 精排（`[kb] rerank-enable`，失败降级融合序）；返回 hits 含 document_title / heading_path / content / score（最终排序分：rerank 分或 RRF 融合分，越大越相关）及 vector_score / keyword_score / fused_score / kg_score 通道明细（kg_score 为 ADR-067 KG 第三通道，缺省关闭，`[kb] kg-enable` + `kb.kg_enabled` 均开启才参与；KG 失败降级双通道零差异），供引用溯源；工具签名不变 |
| `run_skill_script` | skill   |      ✗      |     <br />    | catalog 非空时注册；执行技能 `scripts/` 下捆绑脚本（`.py`/`.sh`/`.swift`，白名单技能名+文件名+命令）；结构化 argv 绝不拼 shell；`skills/` 目录只读，CWD 与产物落 workspace（ADR-035 三 MUST）；输出截断与落盘见"工具输出截断与落盘"                                                                                             |

### 工具输出截断与落盘

**脚本类工具**（`run_script` / `run_python_script` / `web_structure` / `run_skill_script`）的输出处置遵循「截断但不丢弃」（ADR-055）：

- 输出超过阈值 **50,000 字节**（硬编码常量 `TOOL_OUTPUT_SPILL_BYTES`，不新增配置项）时，完整输出 **MUST** 落盘至
  `{ctx.workspace}/.agents/tool-result-cache/{tool_name}_{timestamp}.txt`。
- 返回给 LLM 的内容 **MUST** 按阈值**首尾各半**截断（保留头部与尾部），中间以占位符标注被截断字节数。
- 返回文本 **MUST** 包含落盘文件的 **workspace 相对路径**，并点名 `read_file` 工具及其 `offset` / `limit` 参数，引导模型按需读取全貌；
  **MUST NOT** 使用「Read 工具」等可能被误解析为外部工具的措辞。
- 超限内容 **MUST NOT** 被静默丢弃；落盘失败时降级为「已丢弃」占位符 + `warn!` 日志，**MUST NOT** 向上抛错阻断 loop。
- 阈值取值 **MUST** 保证「正文 + 指引」总长小于外层 `agent.tool-output-max-bytes`（默认 51200），否则内层已落盘的输出会被外层
  `OutputTruncator` 二次截断并重复落盘。
- `read_file` **不适用**本条：其输出源（workspace 内文件）可复现，采用行分页 + 行号续读回执（ADR-054），**MUST NOT** 额外落盘。
- 外层 `OutputTruncator`（StepEnd / checkpoint 组装期，ADR-002 决策 1）**MUST** 保留为最终兜底，覆盖未走内层截断的路径（如脚本失败时的 stderr）。

### 终止工具行为

- `finish` 的 `is_terminal()` 返回 `true`；`ask_user` 不再是终止工具（`is_terminal() == false`，改为挂起语义）。

- LoopEngine 在 DISPATCH 后检测到终止工具调用（`finish`）**MUST** 提取结果内容退出循环，返回 `LoopOutcome::Completed`。

- 终止工具触发后、退出循环前 **MUST** 执行一次 StepEnd checkpoint（唯一写入口不变）：
  finish 轮 assistant（reasoning \[+ text（若有，正文+工具调用同响应）] + tool\_use）与 tool\_result 全量落库，**MUST NOT** 丢弃。

- **最终输出拼接（ADR-046）**：`Completed.text` 恒为拼接——finish 轮有流式正文时
  `Completed.text = 正文 + "\n\n" + summary`；无正文时 `Completed.text = summary`；`summary` 为空时
  `Completed.text = 正文`（或空串）。最终输出仅经 `Completed` 返回调用方一次。

- 默认原则：工具参数（含 `finish.summary`）**MUST NOT** 作为正文落库或发送；正文只来源于模型流式输出的
  `type=text` 块（SSE 走 `text_*` 事件）。物化仅用于「无正文兜底」场景——仅当 finish 轮 assistant **无任何真实正文**时，
  才允许将非空 `summary` 物化为一条独立 assistant text 消息（与 finish 轮同坐标、同事务），并以
  `TEXT_MESSAGE_START → CONTENT → END` 三段式事件发布（独立 messageId，零新事件类型）。

- **有正文的分支**：finish 轮已流式产出真实正文（正文+工具调用同响应）时，正文（已流式发布）追加 `summary`
  拼入最终输出构成最终答；此时 **MUST NOT** 物化 `summary` 第二条消息、**MUST NOT** 发布其 TEXT\_MESSAGE 事件，
  `summary` 仅拼入 `Completed.text` 与留存于 `ToolUse.input` 参数。

- 空 `summary`（且无正文）**MUST** 跳过物化与事件发布，`Completed.text` 为空串，finish 轮消息仍 **MUST** 落库。

- 检测到挂起信号（`ToolResult.suspended == true` 或 Hook `Suspend` 决策）**MUST** 停止本轮并返回 `LoopOutcome::Suspended`，run 状态置为 `waiting`（见 §1）。

- 终止 / 挂起检查 **MUST** 在 FEEDBACK（tool\_result 注入上下文）之后执行。

### 产物登记（ADR-028 决策 5 + ADR-034 覆盖去重，ADR-037 解耦 write_file 绑定）

- **触发条件（ADR-037 修订）**：工具层不再做产物登记（移除 `produces_artifact()` 声明与即时登记逻辑）。产物登记改由 LoopEngine **每批 batch 结束**的 **workspace walker** 统一完成：

  - **扫描**：迭代式递归扫描 `session.workspace`（排除 `.agents` 与 `uploads/` 子目录），按 `is_allowed_display_artifact_extension` 展示白名单（排除 ts/tsx/js/py/pyc 脚本类，ADR-044）收集文件相对路径。

  - **比对**：以 `load_artifacts()`（从 `conversations.artifacts` 反序列化）结果为基线，按 `path` 精确匹配：
    - `path` 未登记 → **新增**；
    - `path` 已登记但 `size` 变化 → **更新**；
    - 其余（已登记且 size 未变）→ 无变更，跳过。

  - **●新增派发三动作**（每个变更文件一次，坐标为当前 `(batch, turn)`）：

    1. **单发事件（即时）**：`Custom { source: "artifact", event_type: "artifact-file-written", payload: { path, suffix, size } }`（非三段式；`path` 为 workspace 相对路径，与下述落库同源，前端拼 media URL）。
    2. **artifact 消息（随 `persist_artifact_batch` 同事务）**：`messages` 表插入 `role: assistant, content: [{type: "artifact", path, suffix, size}]`（`suffix` / `size` 与事件同源；旧数据仅 `path` 反序列化兼容，缺省空串）。
    3. **artifacts 全量覆盖**：`persist_artifact_batch` 以合并后的全量 `Vec<{path, suffix, size}>` 整体替换 `conversations.artifacts`（按 `path` 天然去重）。

  - **●更新派发**：已登记 path 的 size 变化 → **发 `artifact-updated` 事件**（payload 同构）+ 一条 artifact 消息 + artifacts 全量覆盖（与新增同一 `persist_artifact_batch` 事务，ADR-037：更新也派发消息，供前端回放留痕）。

- **落盘**：产物消息 + `conversations.artifacts` 更新经 `store::persist_artifact_batch` **单事务**原子提交，与 checkpoint **相互独立、互不干扰**（不在 StepEnd checkpoint 内）。

- **无变更**（无新增且无 size 变化）：**MUST NOT** 派发任何事件 / 消息 / 落盘。

- **失败 / 被 Hook 拦截 / 挂起的产物工具结果** 不再阻塞产物登记——walker 只看磁盘实际落盘结果，非成功落盘的写入不会产生文件、自然不被扫描（ADR-037）。

### artifact 消息不进 LLM 上下文（ADR-028 决策 6）

- 构建推理上下文时 **MUST** 过滤 `ContentBlock::Artifact` 块，**MUST NOT** 注入 LLM：

  - provider 序列化路径（`convert_blocks_to_parts`）块级过滤；

  - 恢复路径（`load_recent_messages` / `model_to_message`）同步过滤（跨 run 恢复的历史不含 Artifact 块）；

  - `convert_history_to_genai` 对块级过滤后 parts 为空的非 System 消息**整条跳过**（不产生 `content: []` 的 assistant 请求）。

- 展示 / 回放路径（REPL history、gateway `MessageRecord`）**保留** Artifact 块（前端展示 + 历史回放用途）。

### file 块转提示文本注入 LLM（ADR-053）

- `ContentBlock::File { path }` 是**用户上传文件引用**（区别于 Artifact——产物不进 LLM，file 引用**必须进入** LLM 上下文）。

- **路径提示仅进 LLM 提示词（ADR-053 决策 6 修订）**：用户在 `POST /chat` 传含 file 块的消息时，服务端**落库保存原始块原样**（不掺拼接文本，前端按用户输入展示）；`job.input_text`（worker 的 `effective_input`，即发给 LLM 的提示词）在派生时自动补齐——已有 text 块 → 拼接 `用户上传文件在：{路径}`；无 text 块（缺省）→ 兜底 `用户传了个文件在{路径}但是什么都没说`。补齐后 `input_text` 非空（纯 file 消息 → `has_input` → batch 语义完整）。前端**不强制**带 text 块。

- `convert_blocks_to_parts` 将 file 块映射为提示文本：`[用户附带了文件: {path}，请使用 read_file 工具读取该文件内容后进行分析]`，引导模型调用 `read_file` 按 workspace 相对路径读取。

- 上下文压缩摘要（`serialize_history_for_summary`）以 `[用户附带了文件: {path}]` 保留 file 引用语义，不丢失文件引用。

- 展示 / 回放路径（REPL history）以 `[file] {path}` 展示。

### 注册保证

- `register_builtin_tools(registry, deno_path, python_path, db, searxng_url)` **MUST** 在 agent 启动时调用一次。

- 基础注册 15 个内置工具（含 `run_python_script`、`ls_dir`、`delete_file`、`web_structure`、`web_fetch`、`web_search`）；名单随 ADR-021/022/034/041/060 演进迭代。

- `run_skill_script` **MUST NOT** 经 `register_builtin_tools` 注册，而由 `SkillManager::register_skill_script` 注册（与 `activate_skill` 同轨；catalog 空则不注册，ADR-035）。

- `searxng_url` 为 `None` 时 `web_search` 仍注册，调用时降级报错（不阻断 agent 启动）。

- `db` 为 `Some`（持久化模式）时记忆工具注入 DB 连接读写 `mem_hot`；`None`（纯内存模式）时降级为空读/跳过。

- 后续 MCP / A2A 工具 **MUST** 在内置工具之后追加注册。

### Skill 扩展（ADR-008 / plan 08）

技能遵循 Agent Skills 开放标准（agentskills.io）：`{skills_root}/**/SKILL.md` frontmatter 解析（name / description 必需，宽松校验：结构性缺失跳过、风格问题 warn 照常加载），catalog 三级渐进式披露。

> **ADR-031 绑定装配语义**：当资源资产模型生效时，装配取"仅 agent 绑定的集合"（`agent↔skill` 绑定集 + 运行时拷贝进 conversation 沙箱），见 §12.3；本节的供给来源/信任分级/激活机制/渐进披露/安全策略全部沿用。

#### 供给与信任

- 三来源供给：内置（`{workspace}/skills/builtin/`，种子常量幂等落盘，trust=High）、租户（`{workspace}/skills/{tenant_id}/` + `agent_skills` 表，trust=Medium，落盘 `{skills_dir}/{tenant_id}/{name}`，ADR-039）、远程（Git URL 安装，trust=Low）；workspace 内 `.agents/skills/` 经 `skill-trust-workspace` 显式信任后按 trust=Low 加载（默认关闭）。

- 来源与信任级 **MUST** 由供给方注入（loader 按目录注入），技能文件自身 **MUST NOT** 声明信任（防伪造）。

- 同名合并按来源分层（低 → 高）：内置 < 租户 < 远程（workspace 内技能与远程安装同属 remote 层）；**同层冲突 DB 记录胜出**（启用状态以 DB 为准），低层 DB 记录不覆盖高层目录扫描（租户目录覆盖内置、workspace 覆盖租户的 shadow 语义保持）。

- `agent_skills` 属管理路径读写（CLI / 上传）；LoopEngine 运行时不写技能表（激活不产生 DB 写，不触碰 checkpoint 唯一写入口红线）。

#### catalog 与激活

- `skill_enable == false` 时 **MUST NOT** 注入 catalog 段、**MUST NOT** 注册 `activate_skill`（行为与无技能完全一致）。

- catalog 为空时不注册 `activate_skill`（决策 D7：不向模型展示空能力目录）；catalog 超 `skill-max-catalog` 时截断（超限 warn）。

- system prompt 段落顺序 **MUST** 为：base → skill catalog 段（静态）→ 工具清单 → 冷记忆 → 温记忆 → 已激活技能正文段（每轮刷新）→ 任务锚点。

- 已激活技能正文 **MUST** 经 system prompt 注入而非 tool\_result（免疫滑动窗口裁剪、跨 batch 保持）；激活状态存 `SkillManager`（会话内 Mutex 集合），checkpoint 恢复后丢失可接受（模型可重新激活）。

- `activate_skill` 激活成功返回结构化包装（`<skill_content>`：正文 + 技能目录 + `<skill_resources>` 资源相对路径清单）；二次激活返回"已加载"提示（`newly_activated = false`，去重不重复注入全文）。

- 低信任（trust=Low）技能激活时，工具执行审计记录（`agent_tool_executions.args`）**MUST** 追加 `trust: "low"` 标记（报表区分来源信任级，不改工具行为）。

#### 用户显式激活（ADR-008 决策 3 辅路径）

- 用户输入以 `/技能名`（catalog 内技能名）开头时，`LoopEngine::run` 入口 **MUST** 拦截并直接激活该技能（不进 LLM 决策），技能正文经 system prompt 注入，剩余文本作为用户消息；剩余为空时以技能名作为用户消息。

- 技能名不在 catalog / 输入不以 `/` 开头 → 按普通输入处理；激活失败（如文件缺失）→ `warn!` 并按普通输入处理，不阻断。

#### allowed-tools 执行期校验（设计文档决策 5）

- 技能 frontmatter 声明 `allowed-tools`（空格分隔工具名）时，激活期间工具调用 **MUST** 按该清单校验；未声明的按默认策略（全部只读工具 + `run_script` + `run_skill_script`）。

- 校验时机：DISPATCH 执行前（与 PreToolUse hook 同层，hook 放行后校验）；不通过 **MUST** 返回 `ToolResult::error`（不执行工具、不 panic、loop 继续让模型自我修正）。

- 多技能同时激活时取**交集**：任一已激活技能禁止即拦截。

- 豁免：`activate_skill` 与循环控制工具（`finish` / `ask_user`）不受白名单限制；无已激活技能时不校验（行为与现状一致）。

#### 装配容错

- 技能装配（种子落盘 / 扫描 / DB 合并）失败 **MUST NOT** 阻断 agent 启动：仅 `warn!` 并按未启用技能处理（`skills = None`）。

- 目录扫描规则：深度 1（`root/*/SKILL.md`），跳过 `.git` / `node_modules`，子目录上限 2000；同名技能保留后扫描到的（shadow，warn）。

### MCP 扩展（ADR-009 / plan 09 → ADR-031 扩展）

MCP（Model Context Protocol）扩展允许 agent 首 turn 动态装配远端 MCP server 的工具，实现跨进程工具复用。

> **ADR-031 装配语义**：装配取"仅 agent 绑定的集合"而非按 tenant 全量；MCP 仅本租户可绑定、不上市场、平台永不内置 MCP，见 §12.2/§12.3。下述 `tenant_id` scope 表述在绑定模型生效时由 `agent↔mcp` 绑定集覆盖。

#### 装配时机与入口

- LoopEngine `run()` 首 turn（`mcp_assembled` 原子标记幂等）：在 seed\_messages 构造之后、run\_inner 之前，调用 `load_and_register()`。

- `mcp_enable == false` 时 **MUST NOT** 装配（行为与无 MCP 完全一致）。

- 纯内存模式（`store == None`）**MUST NOT** 装配（无 DB 连接无法查询 server 元数据）。

- 装配入口：`enable_mcp(&AppConfig)` 复制标量到 `McpRuntimeConfig`（不持 AppConfig 引用——生命周期安全）。

#### 装配流程（load\_and\_register）

1. 查询 `agent_mcp_servers` 表中 `enabled = true` 且未软删的 server 元数据（按 `tenant_id` scope）。
2. 超过 `mcp_max_servers` 上限时 **MUST** 截断（防注册表膨胀与握手风暴），`warn!` 日志。
3. 逐个 server：解密密钥（AES-256-GCM）→ 按 `transport` 三态分派握手（`auto` 先 GET 探测再选 Streamable HTTP / legacy SSE，`streamable_http` / `sse` 强制直连不探测）→ 拉取 tools/list → 注册 McpTool 到 ToolRegistry。装配为并发（Semaphore 限 `assemble_concurrency`）；握手/工具拉取瞬时错误（`McpConnectError::is_retryable`）做指数退避有限重试（`connect_max_retries`），确定性错误立即失败。
4. 同一 server 的多工具共享同一 `McpConnection`（Arc 共享，生命周期 = 单次 run）。
5. MCP 工具 **MUST** 在内置工具之后追加注册（§9 注册保证的既有契约）。

#### 容错与状态回写

- 单 server 装配失败 **MUST NOT** 阻断其他 server：`warn!` 日志 + `set_server_status(failed, reason)` + `continue`。

- 装配成功 **MUST** 回写 `set_server_status(connected, last_synced_at = now)`。

- `set_server_status` 属诊断写（管理路径），非 checkpoint 载荷（不触碰 §10.1 唯一写入口红线）。

#### 认证与密钥安全

- 认证方式（`auth_type`）：`none` / `bearer` / `api_key`；非 `none` 时 **MUST** 从 DB 解密 `auth_secret` 注入 Authorization header。

- 密钥使用 AES-256-GCM 加密存储（`agent_mcp_servers.auth_secret`），主密钥由 `mcp_secret_key` 配置项提供（hex 编码 32 字节）。

- `auth_type != none` 但未配置 `mcp_secret_key` 时 **MUST** 跳过该 server 并回写失败状态。

- 错误信息 **MUST NOT** 包含密钥明文。

#### McpTool 行为

- 实现 `Tool` trait，`read_only()` 默认 `false`（保守串行调度，对齐设计文档 §4.3）。

- 注册名 **MUST** 使用命名空间前缀：`mcp__{server_name}__{remote_tool_name}`（plan 01 §2.3），避免与内置工具重名，同时让 LLM 和用户区分工具来源。

- `name()` 返回带前缀的注册名；`call()` 转发时 **MUST** 使用远端原始名（远端 server 不认识前缀）。

- `description()` **MUST** 前置 `[MCP: {server_name}]` 来源标记。

- `call()` 转发到远端 `tools/call`，受 `tool_timeout_secs` 约束。

- 远端返回 `is_error = true` 时 **MUST** 返回 `ToolResult::error`（工具级错误，loop 继续让模型自我修正）。

- 网络/超时错误 **MUST** 返回 `ToolResult::error`（含可读原因，不 panic / 不中断 loop）。

***

## 10. CLI 运行模式

### 命令结构

```
mas agent <COMMAND>

Commands:
  repl    启动交互式验证 REPL（多轮对话 / 挂起恢复 / 状态诊断）
  run     启动 master loop 执行任务
  resume  恢复挂起的 run（提交决策）
  demo    Provider 验证 demo（保留）
```

```
mas skill <COMMAND>        （顶层命令，平台级操作，需 DB 连接）

Commands:
  list                  列出可用技能（名称/来源/信任/启用/版本；内置种子幂等登记后展示）
  install <source>      安装技能：本地目录（trust=Medium）或 Git URL（trust=Low）
                        --tenant-id N（默认 0 = 平台级）  --yes（低信任跳过交互确认）
                        --skill-name <name>（技能集合仓库消歧）
  remove <name>         软删除技能元数据（沙箱目录保留供审计追溯）
  audit <name>          静态审计（frontmatter + 捆绑脚本 + 指令外链）
```

```
mas mcp <COMMAND>          （顶层命令，平台级操作，需 DB 连接）

Commands:
  list                  列出已注册 MCP server（名称/端点/认证/状态/工具数）
  add <endpoint>        添加 MCP server（连接测试 → 确认 → 加密落库）
                        --name <name>      --auth-type <none|bearer|api_key>
                        --tenant-id N      --description <text>
                        --auth-secret <secret>（脚本模式；交互模式从 stdin 读）
                        --yes（跳过工具清单确认）
  remove <name>         软删除 MCP server
  enable <name>         启用 server（首 turn 装配时拉取）
  disable <name>        禁用 server（首 turn 装配时跳过）
  inspect <name>        连接测试 + 展示工具清单 + 回写运行态（connected/failed）
```

### mcp 子命令运行保证

- `mas mcp add` **MUST** 先执行连接测试（connect\_and\_list\_tools），展示工具清单供用户确认后才落库。

- `auth_type != none` 时 **MUST** 交互读取密钥（rpassword 隐藏输入），AES-256-GCM 加密后写入 DB。

- `mas mcp list` / `enable` / `disable` / `remove` 按名称（+ tenant\_id）定位，操作前 **MUST** 校验存在性。

- `mas mcp inspect` 连接测试后 **MUST** 回写运行态（`set_server_status(connected/failed)`）——诊断写，非 checkpoint 载荷。

### run 子命令

| 参数                  | 类型                | 默认值    | 说明                             |
| ------------------- | ----------------- | ------ | ------------------------------ |
| `<INPUT>`           | `String`（位置参数，必填） | —      | 用户输入的任务描述                      |
| `--conversation-id` | `Option<i64>`     | `None` | 关联的 Conversation ID（不传 = 内存模式） |
| `--max-turns`       | `usize`           | `0`    | 最大轮次（0 = 无限制，覆盖配置）             |

### 运行保证

- `--conversation-id` 为 `Some` 时 **MUST** 走持久化模式：创建 DB 连接 → `ConversationContext::new` → `load_checkpoint` 恢复 → LoopEngine。

- `--conversation-id` 为 `None` 时 **MUST** 走纯内存模式：不连 DB，`Session::new_in_memory` → LoopEngine（挂起降级为直接返回文本）。

- `mas agent run` 的最终结果 **MUST** 输出到终端（`println!`，CLI 占位输出豁免）；返回 `Suspended` 时 **MUST** 输出挂起清单并提示使用 `mas agent resume`。

### resume 子命令

| 参数                  | 类型                                       | 默认值          | 说明                    |
| ------------------- | ---------------------------------------- | ------------ | --------------------- |
| `--conversation-id` | `i64`                                    | 必填           | 挂起的 Conversation ID   |
| `--tool-use-id`     | `String`                                 | 必填           | 对应挂起的工具调用             |
| `--action`          | `resume` / `cancel`                      | `resume`     | 恢复或取消                 |
| `--mode`            | `replay` / `use_result` / `pass_to_tool` | `use_result` | 恢复模式                  |
| `--value`           | `Option<String>`                         | `None`       | `use_result` 时的决策结果内容 |

### resume 运行保证

- `mas agent resume` **MUST** 将决策写入 `agent_resume_decisions`，随后按持久化模式重新执行 run（checkpoint 恢复 → 消费决策 → replay 挂起调用 → 继续 step loop）。

- 目标 conversation 非 `waiting` 状态（无挂起可恢复）时 **MUST** 报错退出。

- 恢复模式 `pass_to_tool` 本期未实现时 **MUST** 明确报"未支持"，不得静默降级。

### skill 子命令运行保证

- `mas skill list` **MUST** 先幂等登记内置种子（落盘 + 扫描 + upsert tenant=0），再列出 DB 记录——内置技能在 DB 模式下可见。

- `mas skill install <git-url>` **MUST** 受 `skill-remote-enabled` 硬门禁（默认 false，未开启明确报错）；仅允许 https / git@ 协议（拒绝 file:// 等本地协议，防路径穿越）。

- 低信任（Remote / workspace）安装前 **MUST** 展示内容摘要并交互确认；`--yes` 跳过交互但审计留痕（warn 日志"未经确认安装"）。

- 捆绑脚本存在违规（Deno 进程创建 / 端口监听 / 动态 import / eval / 环境变量 / 越权路径 / 未授权依赖）时 **MUST** 拒绝安装（`--yes` 不能越过硬性危险项）。

- `mas skill remove` **MUST** 软删除元数据（`agent_skills.deleted_at`），沙箱目录保留供审计追溯；重装同名技能由 upsert 覆盖元数据。

- `mas skill audit` 输出 frontmatter 告警 + 脚本静态检查（复用 run\_script 校验管线）+ 指令外链提示；危险项同样拒绝（`check_installable`）。

***

## 11. 配置依赖

Agent 运行时依赖以下配置项（`config.toml` `[agent]` 段）：

| 配置项                     | 类型              | 说明                                                             |
| ----------------------- | --------------- | -------------------------------------------------------------- |
| `workspace`             | String          | agent 工作目录根路径                                                  |
| `deno-path`             | String          | Deno 可执行文件路径                                                   |
| `max-turns`             | usize           | 全局默认最大轮次（默认 0 = 无限制）                                           |
| `max-cost-cny`          | f64             | 全局默认成本上限（元）                                                    |
| `tool-timeout-secs`     | u64             | 单次工具执行超时（秒）                                                    |
| `skill-enable`          | bool            | skill 扩展层总闸（false = 不注入 catalog、不注册 `activate_skill`，行为与无技能一致） |
| `skill-remote-enabled`  | bool            | 远程 Git URL 安装开关（安全默认关，硬门禁）                                     |
| `skill-max-catalog`     | usize           | catalog 注入上限（默认 50；0 = 不限制，豁免数值校验）                             |
| `skill-trust-workspace` | bool            | 是否信任 workspace 内 `.agents/skills/`（安全默认关，开启后按 trust=low 审计加载）  |
| `mcp-enable`            | bool            | MCP 扩展总闸（false = 首 turn 不装配，行为与无 MCP 一致）                       |
| `mcp-max-servers`       | usize           | 单会话装配上限（默认 10；0 = 不限制）                                         |
| `mcp-secret-key`        | Option\<String> | AES-256-GCM 主密钥（hex 编码 32 字节；未配置则加密型 server 无法解密）              |
| `compaction-threshold`  | usize           | 上下文压缩 token 阈值（超过时触发 LLM 摘要压缩，默认 400000）                       |
| `max-warm-records`      | usize           | 温记忆最大注入条数（默认 10）                                               |
| `tool-output-max-bytes` | usize           | 单次工具输出最大字节数（超出截断 + 落盘，默认 51200）                                |

| 配置项                     | 类型              | 说明                                                                                                                                                       |
| ----------------------- | --------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `[llm] public-key-pem`  | Option\<String> | RSA 公钥 PEM（ADR-033 决策 2/3）：仅 gateway（写侧）加载，用于加密 api-key 落库；可空（缺公钥时超管创建 provider 报错）。**配置文件已不再声明 LLM provider / model 资源**（ADR-033 废弃 `[agent.llm]` 配置方式） |
| `[llm] private-key-pem` | Option\<String> | RSA 私钥 PEM：仅 agent/worker（读侧）加载，用于解密 api-key 装配；在线链路缺私钥则装配报错                                                                                             |
| `[llm] tls-insecure`    | bool            | 跳过 TLS 证书校验（默认 false）：置 true 时 DB 链路端点 `tls_insecure` 置开启，`build_client` 注入 `danger_accept_invalid_certs(true)`（自建网关不受信任证书用；生产慎用）                        |

- LLM 资源（provider / model / api-key）统一由数据库 `llm_providers` / `llm_models` 承载（ADR-033），经超级管理员 `/llm` 网关端点配置；配置文件 `[agent.llm]`（base-url / provider / api-key / model）写法已废弃。

- CLI / demo / 纯内存模式不连 DB，走环境变量注入端点：`LLM_BASE_URL` / `LLM_PROVIDER` / `LLM_API_KEY` / `LLM_MODEL`（`endpoint_from_env`）；任一缺失 → `panic!`。TLS 跳过走 `LLM_TLS_INSECURE`（`1`/`true`，见 §2）。

- 配置在 `AppConfig::validate()` 中校验，非法值直接 `exit(1)`。

- 密钥 **MUST NOT** 在日志中打印完整明文。

***

## 12. Agent 定义模型（ADR-031）

> 定义"用户自定义 agent"的资源资产模型与装配语义。依据 ADR-031；
> 取代 ADR-008 的供给来源/所有权模型（格式/激活/渐进披露/信任分级沿用），
> 扩展 ADR-009 的 MCP 装配语义（见 §9.4）。

### 12.1 Agent 定义

- 用户自定义 agent **MUST** 由以下能力面构成：**模型（model\_id →** **`llm_models`/`llm_providers`** **解析，ADR-033）+ budget + systemPrompt + \[skill 绑定集] + \[mcp 绑定集] + \[hook 集] + \[工具白名单]**。

- agent-loop（`LoopEngine`）是**共享写死的主体运行时**（ADR-031 决策 1）：**MUST NOT** 作为可定制零件，**MUST** 在任何 agent 运行时发挥主体作用；用户可定义的是上列能力面旋钮，而非循环状态机本身。

### 12.2 资源资产归属与可见性

- agent / skill / mcp 均为一等资源资产，所有者 **MUST** 为 `tenant_id`（组织）与 `owner_user_id`（个人）两级共存。

- **系统保留 ID**：`tenant_id = 0` 与 `user_id = 0` 代表虚拟系统（虚拟用户 0 属虚拟租户 0）；系统内置 skill 资源默认全局可见。

- **平台永不内置 MCP**（ADR-031 决策 3）：平台要提供工具 **MUST** 走 builtin 工具集 / preset 模式，**MUST NOT** 通过内置 MCP server 供给。

- **skill 可见性枚举**：`仅自己可见`｜`租户空间内可见`｜`全局可见（市场）`。

- **mcp 可见性枚举**：`仅自己可见`｜`租户空间内可见`；**MUST NOT** 上市场，**MUST** 仅本租户可绑定。

- 可见性 **MUST** 只决定"用户有无关联入口"（能否把该资源绑定到自己 agent），**MUST NOT** 直接代表关联/加载——关联与加载由绑定关系驱动（§12.3）。

### 12.3 绑定与装配

- 存在 **agent↔skill、agent↔mcp 绑定关系**（关联表驱动）。

- **skill 装配 MUST** 取 `仅 agent 绑定的集合`（ADR-031 决策 5）：

  - skill 与租户解耦，可通过**市场订阅**其他用户（不限租户）发布的 skill；

  - 不再按"tenant 全量"装配。

- **mcp 装配 MUST** 取 `仅 agent 绑定的集合`，且 **MUST** 限定本租户内可绑定的 server（ADR-031 决策 5；跨租户绑定/市场订阅不适用）——见 §9.4 装配时机与流程（绑定集语义覆盖"按 tenant\_id scope"表述）。

- **绑定集只装配启用资源**：无论在"仅 agent 绑定集"还是"按 tenant 全量"路径，装配 **MUST** 只拉取 `enabled = true` 且未软删的 skill/mcp（绑定集语义不绕过启停开关，与 ADR-009 §9.4 装配只看 enabled 一致）。

- **存储层单原本**：skill/mcp 的元数据与资源在存储层 **MUST** 只保留一份原本（不复制分发）。

- **运行时拷贝（skill）**：agent 运行时建立**自己的 conversation 沙箱**（`workspace/{conversation_id}/`，沙箱绑 `conversation_id` 而非 `tenant/owner`），找到绑定 skill 后 **MUST** 将 `SKILL.md` **拷贝**进 `workspace/{conversation_id}/.agents/skills/<name>/skill.md`，随后从沙箱加载。

- **跟随式更新**：运行时拷贝 **MUST** 为"逐 run 拉最新"——作者更新原本后，订阅方下一次运行自然取到新版（ADR-031 采纳的建议默认值）。

- **审计元数据保留**：拷贝进沙箱的 skill **MUST** 保留原作者 `source`/`author` 元数据，供运行时审计留痕备查（ADR-031 采纳的建议默认值）。

### 12.4 system\_prompt 结构

- 最终完整 system\_prompt **MUST** 至少由以下段构成：

  1. **用户信息**：当前用户画像（冷记忆）+ 近期用户行为（温记忆）；
  2. **工具 index**：`tools_with_index`；
  3. **技能 index**：`skills_with_index`——由已绑定/可用 skill 的 `SKILL.md` **frontmatter 信封头**（name/description）构造注入；
  4. **custom\_system\_prompt**：用户自定义的**指导主体**（如分阶段编排指令）。

- 用户自定义部分 **MUST** 只作为指导主体段，**MUST NOT** 替代完整 system\_prompt。

- **编排为软指令**（ADR-031 决策 2）：system\_prompt 对 skill 的编排（如"先调数据分析 skill 再调写材料 skill"）仅作全局指导，技能正文 **MUST** 仍依赖模型调用 `activate_skill` 激活（或用户 `/技能名` 显式激活）后注入；

  - "模型可能不执行分阶段编排"（不激活目标 skill）**MUST** 视为可接受偏差，不是契约违约；

  - 未来若需强编排，可升级为"绑定即自动注入"——当前不启用。

### 12.5 安全扩展点（预留，不生效）

- 与个人所有权 / 市场订阅相关的安全约束（如跨租户订阅的信任/审计门禁）**MUST** 当前**不实装、默认忽略**，仅保留相关字段作为扩展点（ADR-031 决策 6）。

- 依据：当前无 bash，外部脚本仅跑 Deno 沙箱（§8），所有安全问题在工具闸门 / Deno 白名单权限控制处已掐死。

- 现有 skill 信任分级（§9.3）与既有 Deno/权限控制 **MUST** 照常生效，不受本节"预留"影响。

### `[kb]` 知识库配置段（ADR-064）

| 配置项 | 类型 | 说明 |
| --- | --- | --- |
| `[kb] enable` | bool | 知识库能力总闸（默认 false：agent 不装配 `kb_search`、worker 不跑 ingestion） |
| `[kb] embedding-provider` | String | 一期仅 `openai-compat` |
| `[kb] embedding-base-url` | String | OpenAI 兼容端点根地址（含 `/v1`） |
| `[kb] embedding-api-key` | String | api-key（本地端点可空） |
| `[kb] embedding-model` / `embedding-dim` | String / u32 | 模型名与向量维度（dim 必须与模型输出一致；一期支持 1024 / 2048，客户端请求显式带 `dimensions` 参数——智谱 Embedding-3 缺省输出 2048 维，需显式对齐） |
| `[kb] embedding-batch-size` | usize | 单次 embedding 请求批量（默认 32） |
| `[kb] search-top-k` | usize | `kb_search` 默认返回条数（默认 5） |
| `[kb] chunk-max-chars` / `chunk-overlap-chars` | usize | 切片目标长度 / 重叠（默认 1600 / 200） |
| `[kb] recall-n` | usize | 混合检索每通道召回数（向量/关键词各取 N 后 RRF 融合，默认 50，ADR-065） |
| `[kb] rerank-enable` | bool | rerank 精排开关（默认 false：仅 RRF 融合序，ADR-065） |
| `[kb] rerank-base-url` / `rerank-api-key` / `rerank-model` | String | rerank 兼容端点（Jina/Cohere/BGE 兼容 `POST {base}/rerank`）；失败降级 RRF 序不阻断检索 |
| `[kb] kg-enable` | bool | KG 第三通道开关（ADR-067，默认 false：仅双通道） |
| `[kb] kg-base-url` / `kg-api-key` / `kg-model` | String | KG 抽取与查询关键词提取的 OpenAI 兼容 chat 端点（建议便宜小模型；查询期一次关键词提取调用，失败降级） |
| `[kb] kg-max-gleaning` / `kg-similarity-threshold` | u32 / f32 | 抽取追问轮数（默认 0）与实体向量相似合并阈值（默认 0.9） |

**门禁语义（行为契约级，ADR-064 决策 6，缺一不可）**：

1. **工具注册门禁**：`kb_search` 仅在会话初始化装配点按 `agent_kb_bindings`（enabled 且未软删）非空才注册；未关联 agent 的工具列表中不存在该工具。
2. **检索执行门禁**：`KbService::search_for_agent` 每次调用从 DB 读取白名单，调用方不可指定或扩大检索范围；越权传入未关联 `kb_id` 拒绝并记 warn 告警日志。
3. **存储层隔离**：向量检索 SQL 恒带 `kb_id = ANY(白名单)` + `tenant_id = 调用方租户` 过滤，且仅检索 `ready` 且未 `stale` 文档。
4. 租户校验先于门禁白名单（`tenant_id` 恒出现在 binding 与 chunk 查询中）。

**ingestion 流水线**（worker 侧，ADR-064 决策 5）：`kb_documents` 状态机 `uploaded → parsing → chunking → embedding → ready / failed`；claim 走 `FOR UPDATE SKIP LOCKED`（多 worker 安全）；失败短路落 `error`；`stale = true` 的 ready 文档复用 chunks 仅补跑 embedding 段；启动时中间态超 30 分钟重置回 `uploaded`（崩溃恢复）。

**KG 抽取段**（worker，ADR-067，增强不依赖）：embedding 完成、文档置 ready **之后**，仅当 `kb.kg_enabled=true` 且 `[kb]` kg 配置齐全时执行；按 chunk 内容映射（`kb_chunk_entities` 非空即已建图）增量跳过；失败仅 warn 不影响 ready（可重跑补抽）。
