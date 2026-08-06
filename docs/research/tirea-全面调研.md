# Tirea（Awaken）Rust AI Agent 框架全面调研

> 调研对象：crates.io 上发布的 `tirea` / `tirea-*` 系列 crate（v0.5.0），以及其 GitHub 仓库当前主分支（`AwakenWorks/awaken`，0.6.0 设计大改）。
> 调研时间：2026-08。资料来源：crates.io、docs.rs、GitHub 源码与官方文档站（awakenworks.github.io/awaken）、仓库内 ADR 文档（docs/adr/0001~0042）。
>
> 注意：本项目经历多次改名，以下统称 **Tirea**（crates.io 上的发布名），当前主分支代码名为 **Awaken**，两者是同一项目的不同发布阶段。

---

## 一、概述与命名沿革

Tirea 是一个 **checkpoint 驱动、plugin-first 的 Rust AI Agent 运行时**（GitHub About 原话："a checkpoint-driven, plugin-first runtime for building deterministic, resumable AI agents with durable thread state"），目标是"用 Rust 构建 agent 能力，一套运行时同时服务 AI SDK / AG-UI / A2A / MCP / ACP 多种客户端协议"。

命名沿革（依据 commit 历史、README、CHANGELOG 交叉验证）：

| 阶段 | 名称 | 说明 |
|------|------|------|
| 0.2.x | `awaken-agent` | 最早以该名发布到 crates.io |
| 内部代号 | `carve` | 仓库内部代号 |
| 2026-02 | `tirea` | commit 记录"rename carve → tirea across entire codebase"；以 `tirea` / `tirea-*` 系列发布到 crates.io |
| 2026-05 | `awaken` | 0.5.0（2026-05-10）、0.6.0（2026-06-09）；`tirea-ai/tirea` 仓库重定向至 `AwakenWorks/awaken` |

crates.io 上 `tirea` 目前 10 个版本、约 265 次总下载；`tirea-extension-permission` 约 1217 次下载——**体量很小，是极早期项目**（GitHub 0 star / 0 fork，作者单人 Chai Zhenhua）。但工程文档极其完备（42 篇 ADR），架构思考深度远超同体量项目。

### 1.1 发布形态：一整套 workspace

crates.io 上 `tirea` 0.5.0 生态（均为同一仓库发布）：

| crate | 定位 |
|---|---|
| `tirea` | 伞形 facade crate（69 SLoC），feature 开关：`core`(默认) / `ag-ui` / `ai-sdk-v6` / `mcp` / `postgres` / `nats` / `full`；re-export `tirea-contract` 与 `tirea-state`；模块为 `composition` / `extensions` / `prelude` / `runtime` |
| `tirea-agent-loop` v0.3.0 | **LLM 推理引擎、工具调度、流式执行循环**（master loop） |
| `tirea-contract` / `tirea-state` | 契约类型 / 类型化 State 引擎（CRDT 式 merge） |
| `tirea-extension-permission` | 工具级权限策略 + 用户审批门控 |
| `tirea-extension-skills` | Skill 发现、激活、资源加载 |
| `tirea-extension-handoff` | 同线程 agent 切换（动态 overlay） |
| `tirea-extension-reminder` | system-reminder 注入（跨 turn 持久上下文） |
| `tirea-extension-a2ui` | 通过 AG-UI 协议向前端渲染交互式 UI 组件 |
| `tirea-protocol-ag-ui` | AG-UI 协议事件编码 + 历史适配 |
| `tirea-protocol-ai-sdk-v6` | Vercel AI SDK v6 UI Message Stream 编码/输入适配 |
| `tirea-protocol-acp` | Agent Client Protocol（JSON-RPC 2.0）编码适配 |

当前主分支（awaken 0.6）crate 划分进一步细化：`awaken`（facade）、`awaken-runtime-contract`、`awaken-server-contract`、`awaken-runtime`、`awaken-server`、`awaken-stores`、`awaken-tool-pattern`、`awaken-eval`、`awaken-doctest`、`awaken-protocol-a2a`、`awaken-ext-{mcp,skills,permission,reminder,observability,deferred-tools,generative-ui}`。

### 1.2 两种使用模式

- **Runtime library 模式**（`awaken-runtime`）：进程内库使用，调用方自带 HTTP/UI、工具、Provider、Store。
- **Server control plane 模式**（`awaken-server` + `awaken-stores`）：带 HTTP/SSE、五大协议适配器、Mailbox 编排、`/v1/config/*` 托管配置、注册表快照、Admin Console。

---

## 二、核心架构：四机制 + 九相位执行模型（Master Loop 的心脏）

Tirea 的 master loop 不是简单"reason → tool → feedback"循环，而是一个**相位驱动的插件执行引擎**。其设计约束（ADR-0001）是系统**恰好只有四种交互机制**，任何插件交互、控制流决策、外部操作必须且只能走其中一种：

### 2.1 四种机制（ADR-0001）

| 机制 | 语义 | 关键不变量 |
|---|---|---|
| **State**（持久可观测数据） | 跨 phase/step 持久的数据，经 `StateCommand.update` → `MutationBatch` → `StateStore.commit()` 变更；读取只走不可变 `Snapshot` | 每个 `StateKey` 声明 `MergeStrategy`（`Exclusive` / `Commutative`）；合并确定性强 → **replay 安全的基础**；State 禁止当临时队列用（写-读-清模式必须改用 Action） |
| **Action**（延迟一次性工作） | `schedule_action` 入 `PendingScheduledActions` 队列，带 `phase` 字段决定何时可消费；EXECUTE 阶段按注册 handler 处理 | 未知 action key 在 `submit_command` 即拒绝（立即暴露拼写错误）；每个 action 恰好消费一次；convergence loop 至多 16 轮 |
| **Effect**（fire-and-forget 外部 I/O） | `emit::<E>` 在每次 commit 后内联派发 | handler 是终结性的（不再产生 action/effect），防止反馈回路；**不用于控制流**（Terminate/Suspend 是 State 而非 Effect） |
| **State Machine**（生命周期） | `RunLifecycle`：`Running ↔ Waiting → Done`；`ToolCallStates`：`New → Running → Succeeded/Failed/Suspended → Resuming → Running/Cancelled` | loop runner 在每个 phase 边界检查状态机做控制流决策；终止条件插件通过写 `RunLifecycleUpdate::Done` 触发终止，无特殊 flag/side channel |

### 2.2 GATHER / EXECUTE 两阶段相位执行

每个 phase 分两个 stage：

```
GATHER  — 同一 frozen snapshot 上并发跑 hooks；每个 hook 返回 StateCommand
          按 MergeStrategy 合并（Exclusive 冲突 → 自动回退为串行重跑冲突 hooks）
          合并后 commit 一次；actions 入队待 EXECUTE；effects 合并 commit 后立即派发
EXECUTE — convergence loop（最多 16 轮）
          出队"匹配当前 phase 且有注册 handler"的 action，跑 handler，commit 结果
          无 handler 的 action 留在队列供 loop runner 直接消费（如 SetInferenceOverride）
```

关键设计点：
- **快照隔离**：GATHER 中所有 hook 看到同一冻结快照，hook 之间互相看不到对方的写入 → 消除了并发 hook 的读写依赖，是自动回退正确性的前提。
- **自动回退**：`Exclusive` key 冲突时运行时自动串行重跑冲突 hooks（要求 hook replay-safe/idempotent）；`Commutative` 冲突直接合并。插件作者无需关心调度。
- **EXECUTE merge-or-fail**：action handler 可以带副作用，冲突按错误处理（不静默重跑，避免重复副作用）。
- **ToolGate 独立于 Action 队列**：工具拦截不走 scheduled action，由 `ToolGateHook` 直接裁决（见 2.5），保证拦截路径 replay-safe。

### 2.3 九个 Phase（0.6 文档站）

```
pub enum Phase {
    RunStart,          // run 开始一次；插件初始化 run-scoped 状态
    StepStart,         // 每个推理轮开始；step 计数 +1
    BeforeInference,   // 最后一次修改推理请求的机会（system prompt / tools / 参数）；可跳过推理
    AfterInference,    // LLM 响应到达；可检查响应、修改 tool call 列表、请求终止
    ToolGate,          // 每个 tool call 执行前的纯裁决 phase：allow / block / suspend / set-result
    BeforeToolExecute, // 仅对将要真正执行的 tool 触发（执行期副作用：metrics、计数、预检）
    AfterToolExecute,  // tool 结果可用后
    StepEnd,           // 推理轮结束；checkpoint 持久化在这里；stop conditions 在这里评估
    RunEnd,            // run 终止（无论何种原因）；清理 + 最终状态持久化
}
```

**Step = 一次推理 + 一轮工具执行**，Run = N 个 Step。`RunStatus`（Created / Running / Waiting / Done）是**所有 ToolCallStates 的投影**（`derive_run_status`）：任一 call Running/Resuming → Running；全部终结且存在 Suspended → Waiting；全部终结 → Done。一个决策到达不会结束等待，必须**所有挂起调用全部解决**。

### 2.4 终止与熔断：Stop Conditions 是插件

内置 stop conditions（可声明式配置于 `StopConditionSpec`，在 `StepEnd` 评估）：

| 变体 | 触发 |
|---|---|
| `MaxRounds { rounds }` | 步数超限 |
| `Timeout { seconds }` | 墙钟超时 |
| `TokenBudget { max_total }` | 累计 token 超预算 |
| `ConsecutiveErrors { max }` | 连续工具失败超阈值 |
| `StopOnTool { tool_name }` | 特定工具被调用 |
| `ContentMatch { pattern }` | LLM 输出匹配正则 |
| `LoopDetection { window }` | 滑动窗口内重复相同工具调用 |

`TerminationReason`：`NaturalEnd / BehaviorRequested / Stopped / Cancelled / Blocked / Suspended / Error`，其中 `Suspended → RunStatus::Waiting`（可恢复），其余 → `Done`。

### 2.5 ToolGate 拦截管线（ADR-0016）

拦截与执行分离：`ToolGate` 纯裁决（Block > Suspend > SetResult 三级优先级），`BeforeToolExecute` 只负责执行期副作用。同优先级冲突记错误日志；高优先级永远压过低优先级（权限 Block 不能被前端 SetResult 覆盖）。

### 2.6 挂起 / 恢复与 HITL（Human-in-the-Loop）

```
Step runner 三阶段：
  Stage 1 ToolGate（串行、逐 call）：裁决 allow/block/suspend/set-result
  Stage 2 BeforeToolExecute（仅 allowed calls）
  Stage 3 Execute：SequentialToolExecutor（默认，遇首个挂起即停）
                  或 ParallelToolExecutor（并行批执行）
若存在挂起 → StepOutcome::Suspended → 落 checkpoint → 发 RunFinish(Suspended) →
进入 wait_for_resume_or_cancel 循环（等待 decision_rx 上的决策）
```

- **部分恢复**：tool_A 的决策先到就立即 replay，tool_B 仍挂起则继续等待。
- **恢复模式**（`ToolCallResume`）：`ReplayToolCall`（原参数重执行）/ `UseDecisionAsToolResult`（决策直接当结果）/ `PassDecisionToTool`（决策作为参数传给工具）。
- **SSE 断线重连**：`ReconnectableEventSink` 允许替换底层 channel——AI SDK 每 turn 一次 HTTP 请求，挂起后旧 SSE 流关闭，新请求到达时 `sink.reconnect(new_tx)` 先于 `send_decision()` 完成，事件不丢失。各协议挂起/恢复信号见协议章。

### 2.7 运行时编排（ADR-0011）

- `AgentRuntime`（0.5）/ `AgentOs`：顶层执行编排器，单一入口 `run(RunActivation)`；返回 `RunHandle { cancel(), send_decision() }`。
- **ActiveRunRegistry**：每 thread 至多一个活跃 run；thread 有 Waiting run + 新决策 → 自动 resume。
- **Handoff 是 re-resolve**：loop 每 step 边界检查 `ActiveAgentKey`，变了就重新 `resolve()`（新 config / env / model / tools），不是重启 loop。
- **CancellationToken**：phase 边界、推理前、工具执行中三处协作式取消。

---

## 三、Plugin 机制（plugin-first 的核心）

### 3.1 五注册表 + RegistrySet（ADR-0010）

| Registry | Key | Value |
|---|---|---|
| `ToolRegistry` | tool_id | `Arc<dyn Tool>` |
| `ModelRegistry` | model_id | `ModelSpec`（provider 指向 + 上游模型名 + 能力 + 定价） |
| `ProviderRegistry` | provider_id | `Arc<dyn LlmExecutor>` |
| `AgentRegistry` | agent_id | `AgentSpec`（纯数据） |
| `PluginSource` | plugin_id | `Arc<dyn Plugin>` |

**没有独立的 Behavior/Extension/Skill/MCP 注册表**——扩展、MCP 桥、Skill 运行时、权限检查器全部都是 `Plugin`。`Plugin::register()` 统一注册：phase hooks、tool permission checker、state keys、scheduled action/effect handlers、**tools**（ADR-0013：plugin 注册的工具是 per-agent-spec 作用域的，只有 `plugin_ids` 包含该插件的 agent 才可见）。

### 3.2 AgentSpec：可序列化的 ID-only 定义

```rust
pub struct AgentSpec {
    pub id: String,
    pub backend: AgentBackendSpec,       // "awaken"(本地) / "a2a"(远端)
    pub model_id: String,
    pub system_prompt: String,
    pub max_rounds: usize,
    pub tool_execution_mode: ToolExecutionMode,
    pub allowed_tools / excluded_tools,  // 0.6 增加 glob: allowed_tool_patterns
    pub plugin_ids: Vec<String>,
    pub permission_rules: Vec<PermissionRuleSpec>,
    pub stop_condition_specs: Vec<StopConditionSpec>,
    pub sections: HashMap<String, Value>,  // 插件专属不透明配置段
}
```

无 trait object、无 `Arc<dyn T>`——纯数据，可 JSON 序列化、配置文件声明、跨网络传输。运行时 `resolve(agent_id) → ResolvedRun`（持有 live 引用：executor / tools / plugins）。

### 3.3 扩展 crate 组织约定（ADR-0013）

```
awaken-ext-xxx/
  src/
    lib.rs              # Public API 导出
    plugin/mod.rs       # Plugin struct + Plugin trait impl
    plugin/hooks.rs     # PhaseHook 实现
    tools/mod.rs        # Tool 实现（单工具则 tools.rs）
    state.rs / types.rs / error.rs
```

插件自包含：调用方只需 `builder.with_plugin(id, plugin)`，无需单独接工具。官方/发布态扩展一览（README）：

| 扩展 | 功能 |
|---|---|
| **Permission** | 工具名/参数级 Allow/Deny/Ask 规则；Ask 通过 mailbox 挂起走 HITL |
| **Reminder** | 工具调用匹配配置模式时注入上下文消息 |
| **Observability** | OpenTelemetry trace + metrics，对齐 GenAI Semantic Conventions |
| **MCP** | 连接外部 MCP server，其工具注册为原生工具 |
| **Skills** | 发现 skill 包，推理前注入目录 |
| **Generative UI（A2UI）** | 通过 A2UI / JSON Render / OpenUI Lang 流式渲染声明式 UI 组件 |
| **Deferred Tools** | 用 `ToolSearch` 隐藏大 schema 工具 + 概率延迟 + 空闲工具去激活 |
| **Handoff** | 同线程 agent 切换（动态 overlay） |

---

## 四、Checkpointer（检查点系统）——最硬核的部分

### 4.1 事务性 Thread+Run 检查点（ADR-0012）

问题：对话历史（thread messages）与 run 快照（RunRecord.state）分开持久化会产生 split-brain——thread 更新了但 run 状态陈旧（反之亦然），resume 正确性被破坏。

方案：`ThreadRunStore` 提供原子 `checkpoint(thread_id, messages, run)`，**一次事务**同时落 thread messages + run record（含 state）。运行时只依赖这一个持久化通道，无拆分的双写路径。

### 4.2 0.6 的收口：CommitCoordinator 是唯一持久化写入口（ADR-0036/0038）

- `CommitCoordinator::commit_checkpoint` 是 runtime 层**唯一**的持久化写入口；`DurableEventSink` 只转发 live 事件 + normalize + stage，**绝不直接 append EventStore**。
- 写入载荷 `ThreadCommit` 是 **append-only** 的：message **delta** + `expected_message_count` 乐观锁守卫 + `RunRecord` 投影 + 可选 thread-scoped state 快照。没有 overwrite 模式——已提交的消息日志永不被就地重写，并发/过期写者不可能截断历史；版本不匹配返回 `MessageVersionConflict`，写者重读重建 delta。
- 配套对称读 `load_checkpoint(thread) → CheckpointSnapshot`（有效消息视图 + message_version + 最新 RunRecord + thread state，一次读齐，resume 不会撕裂）。
- **KeyScope 分区**：run-scoped keys 挂在 `RunRecord.state`；thread-scoped keys 写入独立 `thread_state` 存储，**与 message/run 同一事务**。resume 时 thread-scoped keys 从 `load_thread_state` 权威恢复（与"哪个 run 最后写的"无关）。
- **Compaction 也是 append-only**：压缩 = 追加一条带 `CompactionMark { from_seq, to_seq }` 的 summary 消息；原始消息仍在日志中，`effective_messages` 视图把该区间折叠成 summary。同样受版本守卫约束，过期异步压缩会输掉竞争并重试而非覆盖新消息。
- 持久化管道：`DurableEventSink`（stage-only 端口）→ `CanonicalEventStager`（`Arc<dyn>`，窄端口）→ server 拥有的 `Arc<EventBuffer>`（实现 stager）→ `StagingCommitCoordinator`（唯一能 `drain()` 的视图）→ `ThreadCommitStagedWrites::with_server_events(...)`（server 事实随 checkpoint 原子提交）。
- server 事件分两级：**committed tier**（挂在 checkpoint 计划里，随事务回滚）+ **advisory tier**（`OutboxServerEventPublisher` 异步发布，返回 Enqueued / 错误）；遥测走独立的 `DiagnosticEventPublisher`（fire-and-forget）。
- **后端**：`MemoryCommitCoordinator` / `PgCommitCoordinator`（严格跨存储事务）/ `FileCommitCoordinator`（仅 dev/local，release 需显式 `AWAKEN_ALLOW_DEV_FILE_COORDINATOR=true`）。Store 后端：InMemory / Sqlite / Postgres / NATS JetStream。
- **检查点时机**：每个 `StepEnd`（每轮推理后）触发——thread messages（append-only）+ RunLifecycle 状态 + persistent state keys + 挂起工具的 ToolCallStates。崩溃/挂起后可从**上一个完整 step** 恢复。

---

## 五、记忆系统支持

Tirea 的"记忆"由多层机制组合，但**没有** LLM 自主决策的长期记忆子系统（README 明确：需要"agent 决定记什么"的记忆请用 Letta）：

| 层 | 机制 | 说明 |
|---|---|---|
| **对话历史** | `ThreadRunStore` / thread 消息日志 | 每个 thread 的完整 append-only 消息日志，checkpoint 原子持久化，resume 恢复 |
| **持久跨 turn 上下文** | `tirea-extension-reminder`（ReminderPlugin） | `ReminderAction` 增减 reminder 项；`inject_reminders` 把 reminder 文本作为 session context 注入；工具调用匹配配置模式时注入——系统提醒是跨 turn 的持久上下文 |
| **Prompt segments** | `PromptSegmentsPlugin` | 把可持久化的 prompt-segment 状态桥接进每次推理的 hidden context |
| **上下文管理** | `ContextPlugin` | 统一上下文插件：**逻辑压缩 + 硬截断 + prompt caching**（0.5 发布形态）；0.6 中 autocompact 阈值由 `effective_policy(agent.context_policy, model)` 夹紧 |
| **长期任务** | Background Tasks | `BackgroundExecutable` 工具可声明后台执行；`TaskStore` 把任务状态存在独立 task thread（`task:<task_id>`）；`BackgroundTasksPlugin` 在 owner thread 维护轻量投影并注入"有活跃后台任务"提醒；配套 `TaskStatusTool / TaskOutputTool / TaskCancelTool` |
| **跨 run 调度** | Mailbox | 持久 run 队列（见 5.1），线程级串行 + 最新优先 + 租约式分布式认领——run 是"可操作对象"而非一次性调用 |

### 5.1 Mailbox：持久 run 队列（ADR-0019）

`RunDispatcher`（内存队列）+ 旧 `MailboxStore` + `ActiveRunRegistry` 三者合并为统一 `Mailbox` 服务，是 server 端**所有持久多请求执行路径**（HTTP / A2A / AG-UI / AI-SDK）的唯一入口：

- **Thread-keyed 路由**：所有 run 请求按 thread 路由；队列里永远看不到 agent_id 作为地址。
- **Run-first write-ahead**：先创建/更新 `RunRecord` + 持久化 message 引用，再 enqueue `RunDispatch`；崩溃后启动时 `recover()` 重放 `Queued` dispatch。
- **六态 dispatch 生命周期**：`Queued → Claimed → Acked | Cancelled | Superseded | DeadLetter`；`Superseded`（线程打断，epoch 提升）与 `Cancelled`/`DeadLetter` 均为终态。
- **租约式分布式认领**：多进程通过 store 上的原子 `claim()` 竞争，`claim_token` + `lease_until`，心跳续租，sweep 回收崩溃消费者的过期租约——**store 即协调层，无需进程间通信**。
- **控制面/执行面分离**：`Mailbox` 决定 run 是否可开始、谁拥有、被 supersede/lost 后怎么办；`AgentRuntime` 决定已认领 run 如何推进（resolve、推理、工具、挂起恢复、取消）。协议/传输层只做编码（SSE / JSON-RPC / stdio 等）。直接 `AgentRuntime::run()` 仍适用于无持久化需求的嵌入式场景。

---

## 六、协议生态：a2ui / ag-ui / a2a / mcp / acp / ai-sdk

**核心原则（protocol-object-model-mapping.md）："Runs 是内部状态，外部消费者只看到 threads"**——`run_id` 从不暴露在 API URL，thread 可以有多个 run，客户端只见 thread。

| 协议 | 路由/传输 | 典型客户端 | 关键映射 |
|---|---|---|---|
| **AI SDK v6** | `POST /v1/ai-sdk/chat` + SSE | React `useChat()` | `thread_id ↔ chatId`；事件经 `AiSdkEncoder` 输出 UI Stream Protocol（TextStart/TextDelta/ToolInputStart/Finish）；断线重连 `GET /v1/ai-sdk/chat/{thread_id}/stream`（无活跃流返 204，有则重放 buffer + 接续 live 事件） |
| **AG-UI** | `POST /v1/ag-ui/run` | CopilotKit `<CopilotKit>` | `threadId ↔ thread_id`；`AgUiEncoder` 输出 `RUN_STARTED / TEXT_MESSAGE_START / RUN_FINISHED` 等；无内建重连，靠 `loadThreadSnapshot` 从持久存储水合 |
| **A2A** | `POST /v1/a2a/message:send` | 其他 agent | `taskId ↔ thread_id`；task 状态 = thread 上最新 run 的状态（`GET /v1/a2a/tasks/:task_id` 轮询）；fire-and-forget 无流式；`awaken-protocol-a2a` 提供 A2A delegate 工具（resolve 时动态注入） |
| **MCP** | `POST /v1/mcp` | JSON-RPC 2.0 客户端 | `awaken-ext-mcp` 把外部 MCP server 的工具注册为原生工具；亦可作为 MCP server 被调用 |
| **ACP** | stdio（`serve_stdio`） | Agent Client Protocol hosts | JSON-RPC 2.0；`session/update` 通知流式推送；client→server 的 `session/update` 承载工具决策（resume/cancel） |
| **A2UI（Generative UI）** | 与 AG-UI 同管道 | 前端组件 | `awaken-ext-generative-ui`（tirea 时代为 `tirea-extension-a2ui`）：把声明式 UI 组件（OpenUI Lang / JSON Render）作为流事件渲染到前端，模型可"画"出表单/按钮等待用户交互 |

挂起/恢复信号按协议：AI SDK 用 `finish(finishReason: "tool-calls")`；AG-UI 用 `RUN_FINISHED(outcome: "interrupt")`；恢复都是新 HTTP POST → reconnect → `send_decision`。

---

## 七、Skill 支持（agentskills spec 渐进式披露）

`awaken-ext-skills`（tirea 时代 `tirea-extension-skills`）：

- **发现源**：文件系统（FsSkill）/ MCP / 内嵌（EmbeddedSkill）。
- **对齐 [agentskills 规范](https://agentskills.io/specification) 的 progressive-disclosure 模型**：启动时只向模型披露 `name + description`，激活时才加载完整 `SKILL.md`，资源按需加载；模型自己决定何时用 skill。
- **Frontmatter**：核心字段 `name / description / license / compatibility / metadata / allowed-tools`；Awaken 扩展字段 `when-to-use / arguments / argument-hint / user-invocable / disable-model-invocation / model / context(inline|fork)`；`paths` 非标准、解析但惰性（不参与可见性判定）。
- **可见性机制**（ADR-0020）：run-scoped `SkillVisibility` state key（Visible/Hidden）+ `Show/Hide/ShowBatch/SetBatch/SeedBatch` 动作；`disable-model-invocation` 是硬门槛——既从目录隐藏又阻断所有模型面工具（`skill` / `load_skill_resource` / `skill_script`），显式 `Show` 也不能覆盖；`user-invocable`（`/skill-name` 斜杠路径）与模型调用正交。
- **参数替换**：`activate()` 默认做 `${ARG_NAME}` 与 `${SKILL_DIR}` 替换。
- **0.6 变化**：可见性从可插拔 trait 降为声明式元数据（`effective_visibility(meta, state)`），与 permission 的机制-策略分离模式一致。

---

## 八、其他值得称道的特性

1. **Tune-first 工作流（托管配置）**：agent 行为是"受管资源"而非代码改动。`ConfigRecord<T>` + CAS 信封 + 字段级 patch + 读时合并（0.5）；prompt / 模型绑定 / reasoning effort / stop policies / 工具描述 / 权限 / reminders / skills / delegates 都可通过 `/v1/config/*` 或 Admin Console 在线调整，Validate → Save → preview-chat → adjust 闭环。
2. **注册表发布与运行时 pinning（ADR-0035）**：工具/agent 注册表可版本化发布，运行时 pin 到指定版本；live registry 对 pinned scope 禁用（解析失败即关闭）。
3. **Model Pool 路由与故障转移（ADR-0042）**：`BackendProfile::check(&BackendRequirements) -> CapabilityDecision`，typed capability 维度（cancellation / continuation / decisions / overrides / frontend tools / persistence / waits / transcript / output）。
4. **Eval 框架**：fixture 驱动 eval、数据集捕获、eval run、基线 diff（`awaken-eval` + server `/v1/eval/*`）。
5. **可观测性**：OTel traces/metrics（GenAI Semantic Conventions）；trace 持久化与归因（ADR-0030）；实验路由（ADR-0031：consistent-hash 变体分配，仅经 trace 暴露）。
6. **审计与恢复**：admin audit log（谁改了什么）+ 一键 restore（0.5）；`expose_trace_routes / expose_eval_routes` 显式暴露门控 + bearer token 强校验。
7. **CredentialBroker（0.5）**：provider 认证集中管理、统一重试、Vertex SA-JSON 支持；`RedactedString` 保证 `Debug`/`Display` 不泄密、drop 时清零。
8. **Deferred Tools**：概率式延迟加载大 schema 工具 + `ToolSearch` + 空闲去激活（`resolve_mode: Eager/Deferred` 声明式分类）。
9. **全局工具目录 glob**：0.6 新增 `allowed_tool_patterns / excluded_tool_patterns`（`*` 通配 + `\` 转义），deny 优先。
10. **工具描述覆盖（ADR-0029）**：16KB 的 ADR 详述了工具描述在 catalog 层的覆盖/继承机制。
11. **契约分层**：runtime-contract / server-contract 严格分界，编译期保证"写入口唯一"（靠 API 形状而非 grep 白名单）。

---

## 九、成熟度与风险（诚实评估）

| 维度 | 评估 |
|---|---|
| 工程文档 | 极强——42 篇 ADR，设计决策可追溯，边界定义（ADR-0037~0041）非常严谨 |
| 社区/采用 | **极早期**——tirea 名下载 265，0 star/0 fork，单作者；选型需自担维护风险 |
| 版本稳定性 | 0.5→0.6 是 breaking 大改（契约拆分成两个 crate、`RunRequest→RunActivation`、checkpoint 词汇改名）；pre-1.0 变化剧烈，改名史（carve→tirea→awaken）也说明项目仍在探索期 |
| MSRV | 1.93（相当新的工具链） |
| 运行模式 | 明确非 no_std / 非无 Tokio 目标；server 模式绑定其存储/配置生态 |
| 明确不做 | 内建文件/shell/web 工具、可视化工作流编排、Python、LLM-managed memory |

---

## 十、资料索引

| 资料 | 地址 |
|---|---|
| crates.io | [tirea](https://crates.io/crates/tirea)（及 tirea-agent-loop / tirea-extension-* / tirea-protocol-*） |
| GitHub 仓库 | [github.com/tirea-ai/tirea](https://github.com/tirea-ai/tirea) → [AwakenWorks/awaken](https://github.com/awakenworks/awaken) |
| 文档站 | [awakenworks.github.io/awaken](https://awakenworks.github.io/awaken)（含 Run Lifecycle and Phases 等 explanation） |
| docs.rs | [docs.rs/tirea/0.5.0](https://docs.rs/tirea/0.5.0)、[docs.rs/tirea-agent-loop/0.3.0](https://docs.rs/tirea-agent-loop/0.3.0) |
| ADR | docs/adr/0001~0042（重点：0001 相位执行模型、0010 注册表、0011 runtime、0012/0036/0038 checkpoint、0019 mailbox、0020 skills、0037~0041 边界大改） |
| 规范对齐 | [agentskills.io/specification](https://agentskills.io/specification) |
