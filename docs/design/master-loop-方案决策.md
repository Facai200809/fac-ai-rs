# MAS-Rust Master Loop 方案决策

> 本文档基于 [master-loop-调研对比.md](./master-loop-调研对比.md) 的五家调研，给出 MAS-Rust 自己的 master loop 方案。
>
> **修订说明**：本文档以产品级设计为准。以下决策在本修订中确立，覆盖之前的 demo 取向设计：
> - Agent 接收可选 `conversation_id`，有则通过 shared 层高层函数持久化，无则纯内存运行
> - 新增 `agent_tool_executions` 表做结构化工具执行审计
> - Session 携带 `conversation_id` / `tenant_id` / `user_id`，workspace 按 conversation 隔离

---

## 〇、定位澄清（一切设计的前提）

**MAS-Rust 是运行在云端沙箱内的通用任务智能体平台，不是编程智能体。**

这个定位排除了大量"看起来该有"的设计：

| 能力 | 编程智能体需要 | MAS-Rust 需要 | 理由 |
|------|:-:|:-:|------|
| bash / shell 执行 | ✓ | ✗ | 不编程，不需要通用命令执行 |
| 文件编辑（edit/write/patch） | ✓ | ✗ | 不改代码库 |
| Git 快照回滚 | ✓ | ✗ | 没有代码仓库需要保护 |
| LSP 诊断反馈 | ✓ | ✗ | 不做代码分析 |
| 本地权限审批门控 | ✓ | ✗ | **云端沙箱，无本地运行时权限请求** |
| 权限 glob（`git *: ask`） | ✓ | ✗ | 同上，沙箱内不需要逐命令审批 |

**MAS-Rust 需要的**：
- 一门脚本语言运行时（如 Deno），处理数据、逻辑、API 调用等通用任务
- 数据读写能力
- 信息检索（web search / fetch）
- MCP 远程工具 + A2A 远程 agent + Skill 的扩展生态
- 多智能体编排能力

---

## 一、核心判断：分层专精，而非平铺博采

调研的五个项目代表不同抽象层次，不能平铺到同一个"loop"里：

| 层次 | 标杆 | 对 MAS-Rust 的意义 |
|------|------|-------------------|
| **Loop 内核** | Claude Code | 唯一核心，精确复刻其 tool-use 状态机语义 |
| **工程实践** | OpenCode | 只取"doom_loop 检测"等通用项；Git/LSP/bash 相关全部舍弃 |
| **编排能力** | DeerFlow | 多 agent 编排是 MAS-Rust 的核心差异化，作为独立编排层 |
| **产品形态** | OpenWorker | 审批门控因云端沙箱不再需要；state resume 有参考价值 |
| ~~经济优化~~ | ~~Reasonix~~ | 暂不纳入 |

> 砍掉 coding agent 包袱后，方案大幅简化。内核干净，外围只有"编排层"一个真正的上层能力。

---

## 二、Loop 内核：精确复刻 Claude Code 的 tool-use 状态机

内核层只做一件事：**一个确定、可控、可观测的 tool-use 状态机**。

### 2.1 状态机

```
┌──────────────────────────────────────────────────────────┐
│  LoopEngine 单次迭代                                      │
│                                                            │
│  INIT     注入 system prompt + tools + session 上下文      │
│    ▼                                                       │
│  REASON   LLM 流式推理 → AssistantMessage                  │
│    │                                                       │
│    ├─ stop_reason = end_turn ──▶ SUCCESS（终止，输出结果）  │
│    │                                                       │
│    └─ stop_reason = tool_use ──▶ PLAN                      │
│    ▼                                                       │
│  PLAN     解析 tool_use blocks                             │
│    ▼                                                       │
│  HOOK     PreToolUse hook（可选拦截）/ PostToolUse（审计）  │
│    ▼                                                       │
│  DISPATCH 调度执行                                         │
│    ├─ read_only = true  ──▶ 并行 batch                     │
│    └─ read_only = false ──▶ 串行逐个                       │
│    ▼                                                       │
│  FEEDBACK tool_result 注入上下文                           │
│    ▼                                                       │
│  CAP      预算/轮次检查                                     │
│    ├─ 未超限 ──▶ REASON（下一轮）                           │
│    └─ 超限   ──▶ STOP（终止）                              │
└──────────────────────────────────────────────────────────┘
```

> **持久化时机**（当 conversation_id 存在时）：
> - REASON 后：assistant 消息通过 `save_msg_by_conversation_id` 落盘
> - DISPATCH 后：每次工具执行记录写入 `agent_tool_executions`
> - FEEDBACK 后：tool_result 消息落盘
> - CAP 后：累计轮次/成本更新到 `chat_conversations`
>
> 当 conversation_id 不存在（如纯测试场景）时，上述持久化全部跳过，LoopEngine 纯内存运行。

### 2.2 内核四条铁律

1. **只读并行 / 有状态串行**：`Tool::read_only()` 决定调度。查询类并行，写入/脚本执行串行。
2. **PreToolUse / PostToolUse hook**：沙箱内不需要权限审批，但 hook 仍用于审计、限流、工具注入等。
3. **`isError: true` 不中断**：工具失败返回可恢复错误，agent 观察后自我修正。
4. **预算/轮次双熔断**：`max_turns` + 累计成本阈值。

### 2.3 内核坚决不混入的

- ❌ 多 agent 编排 → 编排层
- ❌ 沙箱管理 → 基础设施层
- ❌ 交付物逻辑 → 上层应用

### 2.4 数据持久化策略

LoopEngine 与 DB 的关系遵循「可选 conversation_id + shared 层高层函数」模式。

#### 核心原则

1. **conversation_id 是可选的**：agent 运行入口接收 `Option<i64>` 作为 conversation_id。有值时启用持久化，无值时纯内存运行（测试场景）。

2. **Agent 只调高层函数，不做关联查询**：agent 层不直接操作 sea-orm Entity，不拼查询条件。所有持久化通过 shared 层暴露的高层函数完成：

   | agent 调用 | shared 层实现 | 说明 |
   |-----------|-------------|------|
   | `save_msg_by_conversation_id(db, conv_id, msg)` | 组装 Message ActiveModel + insert | 消息落盘 |
   | `save_tool_execution(db, conv_id, turn, name, args, result, is_error, ms)` | 组装 ToolExecution ActiveModel + insert | 工具审计 |
   | `update_conversation_status(db, conv_id, status, turns, cost)` | UPDATE chat_conversations | 状态同步 |
   | `update_conversation_title(db, conv_id, title)` | UPDATE chat_conversations | 标题更新（agent 运行中自动提炼） |
   | `save_memory_by_conversation_id(db, conv_id, key, value)` | resolve user_id → 写 mem_cold/warm/hot | 记忆写入（自动转换身份） |

3. **Agent 层不引入 DB 连接管理**：`DatabaseConnection` 由上层（CLI / gateway）创建并传入。agent 只接收引用，不管理生命周期。

4. **依赖方向不破**：agent → shared 是合法方向。新增的 shared 层高层函数放在 `shared/db/` 下（新建 `shared/db/agent_store.rs`），不引入反向依赖。

#### 持久化架构

```
上层（CLI / gateway）
  │
  ├── 创建 Conversation 记录 → 得到 conversation_id
  ├── 创建 DatabaseConnection
  │
  └── LoopEngine::new(provider, registry, hooks)
        .run(&mut session, user_input, db: Option<&DatabaseConnection>)

LoopEngine 内（conversation_id 存在时）：
  │
  ├── REASON 后 → shared::save_msg_by_conversation_id(db, conv_id, &msg)
  ├── DISPATCH 后 → shared::save_tool_execution(db, conv_id, turn, ...)
  ├── FEEDBACK 后 → shared::save_msg_by_conversation_id(db, conv_id, &result_msg)
  └── 结束后 → shared::update_conversation_status(db, conv_id, status, turns, cost)

conversation_id = None 时：以上持久化全部跳过
```

#### agent_store 模块设计

放在 `src/shared/db/agent_store.rs`，归属 DB 层。agent_store 是 agent 层唯一的持久化入口，对 agent 层完全屏蔽 sea-orm 细节。

##### conversation_id 自动身份解析

agent 调用持久化函数时只传 `conversation_id`，不传 `tenant_id` / `user_id`。agent_store 内部负责从 conversation 记录解析出身份信息：

```
agent 调用                              agent_store 内部
──────────                              ──────────────
save_msg(conv_id, msg)              →   resolve(conv_id) → tenant_id
                                         组装 Message ActiveModel（tenant_id 自动填充）
                                         operator::insert

save_tool_execution(conv_id, ...)   →   resolve(conv_id) → tenant_id
                                         组装 ToolExecution ActiveModel
                                         operator::insert

save_memory(conv_id, key, value)    →   resolve(conv_id) → (tenant_id, user_id)
                                         entity_type = "user"
                                         entity_id   = user_id    ← 自动转换
                                         组装 Memory ActiveModel
                                         operator::insert
```

不同持久化操作对身份的依赖程度不同：

| 操作 | 需要的身份 | 说明 |
|------|-----------|------|
| `save_msg_by_conversation_id` | tenant_id | message 表自身存 conversation_id，tenant_id 从 conversation 记录带入 |
| `save_tool_execution` | tenant_id | 同上，审计表自身存 conversation_id |
| `save_memory_by_conversation_id` | tenant_id + user_id | memory 表按用户绑定，需 conversation_id → user_id 转换 |
| `update_conversation_status` | 无（只需 conv_id） | 直接 UPDATE WHERE id = conv_id |

##### 性能优化：ConversationContext 一次性解析

为避免每次 save 都查一次 conversation 记录，agent_store 在 LoopEngine 初始化时（conversation_id 存在时）创建一个 `ConversationContext`，一次性解析并缓存身份信息：

```rust
/// conversation 身份上下文（LoopEngine 初始化时创建一次，后续复用）
pub struct ConversationContext {
    db: DatabaseConnection,
    conversation_id: i64,
    tenant_id: i64,
    user_id: i64,
}

impl ConversationContext {
    /// 根据 conversation_id 查询身份（一次性 DB 查询）
    pub async fn new(db: DatabaseConnection, conv_id: i64) -> anyhow::Result<Self>;

    /// 保存消息（使用缓存的 tenant_id）
    pub async fn save_msg(&self, msg: &Message) -> anyhow::Result<()>;

    /// 保存工具执行记录
    pub async fn save_tool_execution(&self, turn: i32, name: &str, args: &serde_json::Value,
        result: &str, is_error: bool, duration_ms: i64) -> anyhow::Result<()>;

    /// 保存记忆（自动使用 user_id 作为 entity_id）
    pub async fn save_memory(&self, key: &str, value: &str) -> anyhow::Result<()>;

    /// 更新对话状态
    pub async fn update_status(&self, status: &str, turns: i32, cost: f64) -> anyhow::Result<()>;

    /// 更新对话标题（agent 运行中自动提炼）
    pub async fn update_title(&self, title: &str) -> anyhow::Result<()>;
}
```

LoopEngine 持有 `Option<ConversationContext>`：有值时所有持久化走 context，无值时跳过。

### 2.5 工具执行审计

每次工具调用（含被 Hook 拦截的）产生一条结构化审计记录，写入 `agent_tool_executions` 表。

#### 新增表：agent_tool_executions

| 字段 | 类型 | 说明 |
|------|------|------|
| id | i64 (PK) | 雪花 ID |
| tenant_id | i64 | 租户隔离 |
| conversation_id | i64 | 关联对话 |
| turn | i32 | 轮次号 |
| tool_name | VARCHAR | 工具名称 |
| tool_use_id | VARCHAR | LLM 分配的调用 ID |
| args | JSONB | 调用参数 |
| result_summary | TEXT | 结果摘要（截断至 4KB） |
| is_error | BOOL | 是否为可恢复错误 |
| denied_by_hook | VARCHAR | 被 Hook 拦截时记录 Hook 名称（nullable） |
| duration_ms | BIGINT | 执行耗时（毫秒） |
| created_at | i64 | 创建时间 |

> 这是产品级可观测性的基础：支持按 conversation 回放完整执行轨迹、按工具统计成功率、按耗时分析瓶颈。不是 hook 的附属品——hook 是决策层，这张表是事实层。

#### 写入时机

- Hook Allow → 工具执行完成 → 写记录（含 result_summary + duration_ms）
- Hook Deny → 不执行工具 → 写记录（is_error=true, denied_by_hook=hook_name）
- Hook Modify → 用修改后的参数执行 → 写记录（args 记录修改后的值）

> conversation_id 不存在时，审计记录同样不写入（纯内存模式）。

### 2.6 Session 身份模型与 Workspace 隔离

#### Session 携带身份三元组

Session 必须携带 `conversation_id` / `tenant_id` / `user_id`，它们在创建时由上层传入：

- `conversation_id`：关联 DB 对话记录，消息/审计/状态持久化的锚点
- `tenant_id`：多租户隔离，所有 DB 写入操作携带
- `user_id`：memory 工具的 scope 依据（`entity_type = "user", entity_id = user_id`）

#### ToolContext 扩展

工具执行上下文同步携带身份信息，让 memory 等工具无需额外参数即可知道"我是谁、为谁服务"：

```rust
pub struct ToolContext {
    pub session_id: String,         // 运行时 UUID
    pub conversation_id: Option<i64>, // 可选 DB 关联
    pub tenant_id: i64,
    pub user_id: i64,
    pub workspace: PathBuf,         // 隔离路径
    pub turn: usize,
}
```

#### Workspace 按 conversation 隔离

每个 conversation 独占一个 workspace 子目录：

```
{workspace_root}/           ← 配置项 [agent] workspace
  ├── conv-1234567890/      ← conversation_id = 1234567890
  │   ├── test.csv
  │   └── output.json
  └── conv-1234567891/      ← 另一个对话
```

路径由 `{workspace_root}/conv-{conversation_id}/` 约定派生，不存储到 DB。

### 2.7 数据模型改造：从占位到业务驱动

> **核心理念**：之前的数据模型（chat_conversations / chat_messages / memory 三层表）全部是占位结构，字段按 CRUD 模板生成，没有考虑 agent 运行时的真实需求。从 master-loop 开始，数据模型必须围绕 agent 实际运行的业务场景重新设计。

#### chat_conversations：补充运行时控制字段

现有字段（占位）：user_id / title / model / system_prompt。

缺失的是 agent 运行时必须的预算控制和状态追踪：

| 新增字段 | 类型 | 用途 |
|---------|------|------|
| status | VARCHAR | 对话状态：`active` / `running` / `completed` / `stopped` / `error` |
| max_turns | Option<i32> | 轮次上限（CAP 熔断依据） |
| max_cost_usd | Option<f64> | 成本上限（CAP 熔断依据） |
| total_turns | i32 | 累计轮次（每轮 CAP 检查时更新） |
| total_cost_usd | f64 | 累计成本（每轮 CAP 检查时更新） |

#### chat_messages：补充轮次标记

现有字段（基本可用）：conversation_id / role / content(JSONB) / token_count。

| 新增字段 | 类型 | 用途 |
|---------|------|------|
| turn | Option<i32> | 轮次号，将同一轮的 assistant 消息 + tool_result 关联为完整单元 |

> turn 字段让「第 N 轮的 assistant 消息 + tool_result」可以作为一个完整单元回溯，对工具执行审计和上下文窗口管理至关重要。

#### agent_tool_executions：新建（见 2.5 节）

结构化工具执行审计表，不复用 sys_agent_logs。

#### memory 三层表：从占位走向语义分层

现有 cold / warm / hot 三张表字段完全相同（entity_id / entity_type / key / value），仅靠表名区分。这是典型的占位设计——三层记忆的区别没有体现到字段层面。

重新定义三层记忆的语义边界：

| 层 | 语义 | 写入时机 | 读取时机 | 关键变化 |
|----|------|---------|---------|---------|
| **cold（冷区）** | 长期用户画像 | 对话结束后由 agent 提炼写入 | 新对话初始化时注入 system prompt | 新增 `source_conversation_id`（来源溯源）、`confidence`（置信度） |
| **warm（温区）** | 近期会话摘要 | 对话结束后写入摘要 | 新对话初始化时作为上下文 | 新增 `source_conversation_id`、`expires_at`（过期时间） |
| **hot（热区）** | 当前会话临时态 | 对话进行中按需写入 | 同一对话内读取 | 从 `entity_id + entity_type` 多态关联改为直接绑定 `conversation_id` |

> 关键变化：hot 层从 `entity_id + entity_type` 多态关联改为直接绑定 `conversation_id`——热区记忆的生命周期与对话一致，对话结束即过期，不属于用户长期数据。cold / warm 层仍按 `entity_id + entity_type`（`"user"` / `"group"`）绑定用户或组。

#### 改造范围与方式

- **shared/models/**：Entity 定义补字段（chat_conversations +5、chat_messages +1、mem_hot 改关联键、mem_cold/warm +2），新建 agent_tool_executions Entity
- **shared/schema/**：DTO 同步增减字段
- **shared/db/agent_store.rs**：新增的高层持久化函数
- **migration**：新增 migration 文件实现表结构变更，不改已有 migration

---

## 三、脚本运行时：LLM 推理 + 脚本计算的分工

这是 MAS-Rust 区别于所有调研对象的核心差异点。

### 3.1 为什么脚本是必需的

LLM 上下文窗口有限，大数据无法全量塞进 prompt。典型场景：

```
用户：分析这份 500M 的 CSV

错误做法：read_data 全量读取 → prompt 爆炸
正确做法：
  1. LLM 生成脚本：按某字段聚合统计，输出摘要
  2. 脚本执行：在沙箱内跑完，返回聚合结果（几 KB）
  3. LLM 拿到摘要做结论性分析
```

这是**LLM 推理 + 脚本计算**的分工模式：脚本负责重活（数据量、循环、精确计算），LLM 负责决策和结论。

### 3.2 设计原则：可用但可控

```
传统 coding agent 沙箱：           MAS-Rust 脚本运行时：
┌──────────────────────┐          ┌──────────────────────┐
│ 完整 OS 环境          │          │ 最小运行时            │
│ · bash + 全套命令     │          │ · Deno 运行时         │
│ · 文件系统全权访问    │          │ · 文件访问限 workspace │
│ · Git                │          │ · 依赖白名单（预置）   │
│ · 语言运行时          │          │ · 网络出口（受限）     │
│ · LSP / 构建工具链    │          │ · 无 shell            │
└──────────────────────┘          └──────────────────────┘
   重、攻击面大                       轻、可用但可控
```

### 3.3 脚本能力定位

Deno 是 MAS-Rust 的核心通用能力——agent 生成并执行脚本处理：

| 用途 | 示例 |
|------|------|
| 数据处理 | JSON/CSV 转换、格式化、聚合统计 |
| API 调用 | 拉取外部数据、调用 webhook |
| 逻辑计算 | 数学运算、条件判断、循环处理 |
| 文本处理 | 正则匹配、模板渲染、摘要 |

脚本执行是一个 **stateful tool**（`read_only = false`），走串行调度。执行有超时和资源限制。

### 3.4 两道安全防线

脚本能力很强，因此安全约束必须前置，而非事后补救。两道防线：

#### 防线 1：依赖白名单（无动态安装）

```
禁止：yarn add / npm install / deno install（无包管理器）
允许：官方标准库 + 平台预置的有限三方库（白名单）
```

预置库覆盖常见任务（如 csv 解析、日期处理、加密、HTTP 客户端等），
以离线缓存方式提供。agent 生成的脚本只能 import 这些库，
**运行时遇到未授权的 import 直接拒绝执行**。

这意味着 agent 不能引入任意依赖——消除了供应链攻击和任意代码执行的风险面。

#### 防线 2：脚本静态校验

脚本提交后、执行前，工具内部做一轮静态检查，拦截越权行为：

| 校验项 | 规则 | 示例拦截 |
|--------|------|----------|
| **路径边界** | 文件读写仅限当前 conversation 的隔离 workspace 目录 | 读取 `/etc/passwd`、写入 `/tmp/..` |
| **禁止 API** | Deno 权限裁剪，关闭危险权限 | `Deno.run()`、`Deno.listen()` |
| **网络出口** | 仅允许白名单域名 | 访问内网地址、非授权 API |
| **代码模式** | 静态扫描可疑模式 | `eval()`、动态 `import(url)` |

校验未过返回 `isError: true`（不中断 loop），agent 观察错误后修正脚本重试。

### 3.5 沙箱坚决不提供的

- ❌ shell / bash 命令执行（没有通用命令行）
- ❌ 动态包安装（无 yarn/npm/deno install）
- ❌ 进程创建（无 `Deno.run()`）
- ❌ 端口监听（无 `Deno.listen()`）
- ❌ workspace 外的文件访问

---

## 四、工具集：通用任务处理（~20 个原子能力）

工具集围绕"通用任务处理"设计，不包含编程工具。分为四类来源统一注册到 ToolRegistry：

### 4.1 内置原子工具

| 类别 | 工具 | read_only | 说明 |
|------|------|:-:|------|
| **脚本** | `run_script` | ✗ | Deno 脚本执行（核心通用能力，受依赖白名单 + 静态校验双重约束） |
| **数据** | `read_data` / `write_data` | ✓/✗ | key-value 或文件读写（沙箱内数据） |
| **网络** | `http_request` | ✗ | 受限 HTTP 调用 |
| **检索** | `web_search` / `web_fetch` | ✓ | 信息检索 |
| **记忆** | `memory_read` / `memory_write` | ✓/✗ | 跨会话持久记忆（按 tenant_id + user_id scope） |
| **通信** | `send_message` | ✗ | agent 间消息（编排用） |
| **任务** | `create_task` / `get_result` | ✗/✓ | 子任务委托（编排用） |
| **控制** | `finish` / `ask_user` | - | 终止/人工介入 |

### 4.2 扩展工具（三类来源统一 trait）

```
内置原子工具 ─┐
MCP 远程工具 ─┼──▶  统一 Tool trait  ──▶  LoopEngine（不感知来源）
A2A 远程 agent ─┘
```

所有来源的 tool 实现 `async fn call(args) -> ToolResult`，loop 只面向 trait 编程。

---

## 五、编排层：多智能体协作（核心差异化）

MAS-Rust 是"多智能体平台"，编排是核心能力。但**编排在 loop 内核之上，通过多 LoopEngine 实例 + delegation tool 实现，内核零改动**。

### 5.1 架构边界

```
编排层 Orchestrator
  ·管理多个 LoopEngine 实例
  ·fan-out 子任务 → 各 agent 独立跑 loop
  ·fan-in 聚合结果
  ·上下文隔离（子 agent 只拿所需片段）
        │
        │ 通过 delegation tool 调用
        ▼
内核层 LoopEngine（不知道"多 agent"存在）
  ·单 agent 闭环
  ·只面向 Tool trait
```

### 5.2 借鉴 DeerFlow 的思想

- **Fan-out → Fan-in**：主 agent 派发子任务，子 agent 各跑独立 loop，结果聚合。
- **上下文隔离**：子 agent 只接收所需上下文，不传完整历史。
- **checkpoint**：long-horizon 任务可暂停/恢复（云端场景下用于控制成本和人工介入）。

### 5.3 不照搬的

- ❌ LangGraph 图引擎——过重，自研编排更可控
- ❌ 把编排塞进内核状态机

---

## 六、明确不做的（避免过度设计）

| 能力 | 不做理由 |
|------|----------|
| ~~bash / shell 执行~~ | 不编程，不需要 |
| ~~文件编辑工具链~~ | 不改代码库 |
| ~~Git 快照回滚~~ | 没有代码仓库 |
| ~~LSP 诊断反馈~~ | 不做代码分析 |
| ~~本地权限审批门控~~ | 云端沙箱，无本地权限请求场景 |
| ~~权限 glob 粒度~~ | 同上 |
| ~~prefix-cache 三区域上下文~~ | 暂不纳入经济性优化 |
| ~~工具调用四遍修复~~ | 针对特定模型，通用 `isError` 自愈已足够 |

---

## 七、自我拷问：博采众长 vs 专学一个

### 四不像的真正成因

不是因为"学得多"，而是**把不同抽象层次的东西混到了同一层**。具体表现：

- 把编排塞进 loop 状态机 → 状态机既不像状态机又不像图
- 把沙箱管理塞进 tool 执行 → tool 职责混乱
- 把产品逻辑塞进内核 → 内核确定性丧失

### 正确做法

| 层 | 该专学还是博采 | 结论 |
|----|:-:|------|
| 内核 loop | **专学** | 精确复刻 Claude Code 的 tool-use 状态机，一个标杆做到极致 |
| 编排能力 | **借鉴思想** | 取 DeerFlow 的 fan-out/fan-in + 上下文隔离，自研实现 |
| 沙箱设计 | **自研** | 云端轻量脚本运行时，无现成标杆完全匹配 |
| 产品能力 | **按需** | 云端场景下大幅精简，砍掉 coding agent 和本地权限的包袱 |

一句话：**内核专一以求可靠，外围分层以求丰富，定位清晰以求不臃肿。** 砍掉 coding agent 包袱后，MAS-Rust 的 loop 内核比任何调研对象都更轻——因为它只做一件事：reason → tool → feedback，服务于通用任务，不背着编程工具的重量。
