# 流式输出 AG-UI 协议改造设计方案

> 依据 [docs/research/ag-ui-协议调研报告.md](../research/ag-ui-协议调研报告.md)（2026-08-07 核验版）：
> AG-UI 是**事件流协议**（非 parts 消息模型），官方事件与 MAS 现有 `AgentStreamEvent`
> 的 start/delta/end 生命周期**近乎 1:1 同构**。
> 改造保留 `StreamEventSink` 接口与 redis 通道，仅将**线上载荷格式**替换为 AG-UI 事件 JSON。
> 参考计划格式：docs/plans/02-streaming-output/。

---

## 一、目标与原则

### 1.1 目标

在不改动 LoopEngine 主循环、不动 `LlmProvider::chat_stream` 与 `StreamEventSink` trait 接口的前提下，
把 redis 通道上的流式载荷从自有 `StreamEventEnvelope` 格式切换为 **AG-UI 事件 JSON**（官方协议，
web-panel / gateway 可直接对接官方 SDK 与 CopilotKit 生态）。

### 1.2 改造原则

1. **接口不动，载荷换格式**——`chat_stream(history, tools, sink)` 与 `sink.emit(AgentStreamEvent)` 签名不变；
   Provider 继续产出内部语义事件（生产端零改动）。
2. **sink 边界做 AG-UI 编码**——`RedisStreamSink` 把 `AgentStreamEvent` 翻译为 AG-UI 事件 JSON 发布，
   仅需维护"当前 run"两个字段（runId / parentRunId），**无需 part 聚合状态**（AG-UI 三段式事件天然与内部事件一一对应）。
3. **redis 通道不变**——channel 名仍为 `agent:stream:{conversation_id}`，一条 PUBLISH = 一个 AG-UI 事件 JSON；
   顺序兜底：`sequence` 保留为事件扩展字段（AG-UI schema `passthrough` 兼容）。
4. **契约同步**——wire 格式是 agent 与消费端的共享契约，同步更新 spec/agent-contract.md 与 ADR-007。

---

## 二、总体架构（改造后）

```
                     ┌─────────────────────────────────────┐
                     │         LoopEngine (不变)            │
                     │  chat_stream(history, tools, sink)   │
                     └──────────────┬──────────────────────┘
                                    │ sink.emit(AgentStreamEvent)   ← 内部语义事件（不变）
                                    ▼
              ┌──────────────────────────────────────────────┐
              │      RedisStreamSink (改造)                   │
              │  · 维护 runId / parentRunId（每轮一个 run）    │
              │  · AgentStreamEvent → AG-UI 事件 JSON         │
              │  · StreamStart → RUN_STARTED                  │
              │  · TextDelta → TEXT_MESSAGE_CONTENT           │
              │  · StreamEnd → RUN_FINISHED                   │
              └──────────────┬───────────────────────────────┘
                             │ PUBLISH agent:stream:{conversation_id}
                             ▼
                       Redis Pub/Sub
                             │
              ┌──────────────┴───────────────┐
              ▼                              ▼
        CLI StreamRenderer           gateway(未来)/web-panel
        解析 AG-UI 事件 JSON          复用 AG-UI 官方 SDK
```

**职责边界**：Provider 只产语义事件（什么内容在流式），sink 负责协议编码（AG-UI 怎么表达）；消费端只认 AG-UI。

---

## 三、Wire 格式设计（核心）

### 3.1 消息类型（redis 通道上的 JSON，每条一个 PUBLISH）

与旧版"AgentMessage + parts + delta 事件"的混合模型不同，**全部载荷都是 AG-UI 事件**，
区分方式即事件 `type` 字段。字段级映射见第 4 节。

| 载荷（AG-UI 事件） | 触发时机 | 内容要点 |
|------|----------|----------|
| `RUN_STARTED` | `StreamStart` | threadId（=conversation_id）、runId（每轮新 UUID） |
| `TEXT_MESSAGE_START` | `TextStart` | messageId（=内部 message_id）、role: "assistant" |
| `TEXT_MESSAGE_CONTENT` | `TextDelta` | messageId + delta（原样转发） |
| `TEXT_MESSAGE_END` | `TextEnd` | messageId |
| `REASONING_MESSAGE_START` | `ReasonStart` | messageId、role: "reasoning" |
| `REASONING_MESSAGE_CONTENT` | `ReasonDelta` | messageId + delta |
| `REASONING_MESSAGE_END` | `ReasonEnd` | messageId |
| `TOOL_CALL_START` | `ToolStart` | toolCallId（=tool_call_id）、toolCallName |
| `TOOL_CALL_ARGS` | `ToolDelta` | toolCallId + delta（JSON 片段，原样转发） |
| `TOOL_CALL_END` | `ToolEnd` | toolCallId |
| `RUN_FINISHED` | `StreamEnd` | threadId + runId + outcome: {type:"success"}；stop_reason 挂扩展字段 |
| `RUN_ERROR` | `StreamError` | message（=error 文本）；threadId/runId 官方 schema 无此字段，如需可作扩展字段 |

### 3.2 事件 JSON 示例

```json
// StreamStart → RUN_STARTED（一轮推理一个 run）
{ "type": "RUN_STARTED", "threadId": "123", "runId": "run_9f2c...", "parentRunId": "run_1a8e...", "sequence": 0, "timestamp": 1786339200000 }

// TextStart → TEXT_MESSAGE_START
{ "type": "TEXT_MESSAGE_START", "messageId": "3fa85f64-...", "role": "assistant", "sequence": 1 }

// TextDelta → TEXT_MESSAGE_CONTENT
{ "type": "TEXT_MESSAGE_CONTENT", "messageId": "3fa85f64-...", "delta": "你好，世", "sequence": 2 }

// ReasonDelta → REASONING_MESSAGE_CONTENT
{ "type": "REASONING_MESSAGE_CONTENT", "messageId": "9c1b...", "delta": "用户想要……", "sequence": 3 }

// ToolStart → TOOL_CALL_START
{ "type": "TOOL_CALL_START", "toolCallId": "call_01J...", "toolCallName": "search_web", "sequence": 4 }

// ToolDelta → TOOL_CALL_ARGS
{ "type": "TOOL_CALL_ARGS", "toolCallId": "call_01J...", "delta": "{\"query\":\"北", "sequence": 5 }

// StreamEnd → RUN_FINISHED
{ "type": "RUN_FINISHED", "threadId": "123", "runId": "run_9f2c...", "outcome": { "type": "success" }, "stopReason": "tool_use", "sequence": 42 }

// StreamError → RUN_ERROR（threadId/runId 官方 schema 无，如需可作扩展字段）
{ "type": "RUN_ERROR", "message": "provider timeout", "sequence": 43 }
```

**扩展字段说明**（AG-UI `BaseEventSchema` 为 `passthrough`，宽松兼容）：
- `sequence`：原 envelope 的全局递增序号，redis 不保证顺序时的兜底排序键。
- `stopReason`：`RUN_FINISHED` 上的扩展字段（官方 `result` 也可承载，但 stopReason 是 MAS 内部既有语义，保留原名防丢信息）。
- `sessionId` / `turn`：进 `CUSTOM` 事件或直接作为扩展字段；**推荐直接作为扩展字段**（零额外事件）。

### 3.3 runId 命名与血缘

- `threadId`：`conversation_id` 的十进制字符串（如 `"123"`）——同一会话所有轮次共享。
- `runId`：sink 在 `StreamStart` 时分配 UUID（前缀 `run_`）——一轮推理一个 run。
- `parentRunId`：上一轮的 runId（首轮为 null）——**协议原生的血缘链取代 `turn` 的排序职责**
  （AG-UI 语义：分支/时间回溯；此处用于表达轮次先后，前端据此构建会话树）。
- `messageId` / `toolCallId`：直接复用内部 `message_id`（text/reason 的 UUID 与 tool 的 tool_call_id），**零新增分配逻辑**。

### 3.4 sink 内部状态机

```
每轮推理:
  StreamStart ──► runId = 新 UUID → 发 RUN_STARTED（threadId/runId/parentRunId）
      │
      ├─ TextStart   ──► 发 TEXT_MESSAGE_START（messageId）
      │    └ TextDelta ──► 发 TEXT_MESSAGE_CONTENT
      │         └ TextEnd ──► 发 TEXT_MESSAGE_END（whole 丢弃——协议无此字段，客户端自行聚合）
      ├─ ReasonStart/Delta/End ──► REASONING_MESSAGE_START/CONTENT/END
      ├─ ToolStart/Delta/End ──► TOOL_CALL_START/ARGS/END（toolCallId = message_id）
      │
  StreamEnd ──► 发 RUN_FINISHED（outcome: success + stopReason 扩展字段）
  StreamError ──► 发 RUN_ERROR（message=error）
```

runId 状态存放在 sink 内（`Mutex<RunState>`，单 agent 进程内串行推理，锁竞争可忽略）；
`StreamError` 后清除本轮 runId，下轮 `StreamStart` 重新分配。

---

## 四、事件映射表（AgentStreamEvent → AG-UI）

| 内部事件（不变） | AG-UI wire 动作 |
|------------------|-----------------|
| `StreamStart` | 分配 runId + parentRunId → 发 `RUN_STARTED { threadId, runId, parentRunId? }` |
| `TextStart { message_id, meta }` | 发 `TEXT_MESSAGE_START { messageId: message_id, role: "assistant" }`（meta 进扩展字段，当前恒 None） |
| `TextDelta { message_id, delta }` | 发 `TEXT_MESSAGE_CONTENT { messageId, delta }` |
| `TextEnd { message_id, whole }` | 发 `TEXT_MESSAGE_END { messageId }`（whole 不发布） |
| `ReasonStart { message_id }` | 发 `REASONING_MESSAGE_START { messageId, role: "reasoning" }` |
| `ReasonDelta { message_id, delta }` | 发 `REASONING_MESSAGE_CONTENT { messageId, delta }` |
| `ReasonEnd { message_id }` | 发 `REASONING_MESSAGE_END { messageId }` |
| `ToolStart { message_id, tool_name }` | 发 `TOOL_CALL_START { toolCallId: message_id, toolCallName: tool_name }` |
| `ToolDelta { message_id, delta }` | 发 `TOOL_CALL_ARGS { toolCallId, delta }`（JSON 片段原样转发，不聚合） |
| `ToolEnd { message_id }` | 发 `TOOL_CALL_END { toolCallId }` |
| `StreamEnd { stop_reason }` | 发 `RUN_FINISHED { threadId, runId, outcome: { type: "success" }, stopReason }` |
| `StreamError { error }` | 发 `RUN_ERROR { message: error }`（threadId/runId 可作扩展字段）；清除本轮 runId |

**统一附加**：所有事件带 `sequence` 扩展字段（sink 原子递增）；`sessionId`、`turn` 作为扩展字段随事件发布。

**保留不映射的字段**：`conversation_id` 用于 redis channel 路由 + 提升为 `threadId`；
`session_id` / `turn` 为扩展字段（兼容旧消费端排障）；`sequence` 兜底排序。

---

## 五、文件改动清单

| 文件 | 动作 | 内容 |
|------|------|------|
| `src/shared/schema/agui.rs` | 新增 | AG-UI wire 类型：事件枚举（tagged `type`，覆盖 RUN_STARTED / TEXT_MESSAGE_* / REASONING_MESSAGE_* / TOOL_CALL_* / RUN_FINISHED / RUN_ERROR）、`AguiRunStarted`/`AguiRunFinished`/`AguiRunError`/`AguiTextMessage*`/`AguiReasoningMessage*`/`AguiToolCall*` 结构 + 扩展字段（sequence/sessionId/turn/stopReason）；序列化示例见文档注释 |
| `src/shared/schema/mod.rs` | 修改 | `pub mod agui;` |
| `src/agent/provider/stream_sink.rs` | 修改 | `RedisStreamSink` 增加 `Mutex<RunState>`（当前 runId / parentRunId）；`emit()` 内做 `AgentStreamEvent → AG-UI 事件` 翻译后发布（sequence 扩展字段照旧递增） |
| `src/agent/provider/core.rs` | 不动 | 语义事件生产端零改动 |
| `src/agent/provider/mod.rs` | 修改 | re-export `agui` 类型（如需要） |
| `src/cli/repl.rs` | 修改 | `StreamRenderer` 消费循环改为解析 AG-UI 事件；`render_stream_event` 改为按 AG-UI 事件渲染（映射见 5.1，输出与现状一致） |
| `spec/agent-contract.md` | 修改 | 流式事件章节替换为 AG-UI wire 契约 |
| `decisions/007-ag-ui-wire-format.md` | 新增 | 记录"流式输出切换 AG-UI wire 格式"决策（注意：006 已被批次轮次计数占用） |
| `src/test/unit/*` | 修改/新增 | agui 序列化单测、sink 翻译单测（stream_event.rs）、repl 渲染适配（repl_stream.rs）、redis_publisher 载荷断言更新 |

### 5.1 关键实现要点

```rust
// src/agent/provider/stream_sink.rs（示意）
pub struct RedisStreamSink {
    pool: Pool,
    conversation_id: i64,
    session_id: String,
    turn: AtomicUsize,
    sequence: AtomicU64,
    // 新增：当前 run 状态（Mutex 保护，单进程串行推理锁竞争可忽略）
    run: Mutex<Option<RunState>>,  // { run_id: String, parent_run_id: Option<String> }
}

// RunState::on_event(event) → Vec<AguiEvent>
//   StreamStart  → RUN_STARTED（分配 runId，parentRunId = 上一轮 runId）
//   TextDelta    → TEXT_MESSAGE_CONTENT（messageId 直传）
//   StreamEnd    → RUN_FINISHED（outcome: success + stopReason 扩展字段）
//   StreamError  → RUN_ERROR；清空 RunState
```

- 翻译是**纯字段映射**：message_id → messageId/toolCallId、tool_name → toolCallName、delta 原样。
  不存在旧方案中"tool 参数 JSON 聚合解析"的负担（AG-UI 的 TOOL_CALL_ARGS 本就是片段流）。
- `TextEnd.whole` 不发布（协议无 whole 字段，消费端按 delta 自聚合；现有 CLI 本就只打 delta + 换行）。
- `timestamp`：AG-UI 事件基类允许 `timestamp`（number，毫秒），直接用 `base::now_millis()`，无 ISO-8601 依赖负担。
- 扩展字段：`#[serde(skip_serializing_if = "Option::is_none")]` 可选序列化，保持载荷精简。

### 5.2 CLI 渲染映射（render_stream_event 重写为按 AG-UI 事件渲染）

| AG-UI 事件 | 渲染 | 与原行为对比 |
|------------|------|--------------|
| `RUN_STARTED` | 静默 | 同 StreamStart |
| `TEXT_MESSAGE_START` | 静默 | 同 TextStart |
| `TEXT_MESSAGE_CONTENT` | 原样打印 delta | 同 TextDelta |
| `TEXT_MESSAGE_END` | 换行 | 同 TextEnd |
| `REASONING_MESSAGE_START` | `\n[思考] `（灰） | 同 ReasonStart |
| `REASONING_MESSAGE_CONTENT` | 灰色 delta | 同 ReasonDelta |
| `REASONING_MESSAGE_END` | 重置 + 换行 | 同 ReasonEnd |
| `TOOL_CALL_START` | `\n[工具] {name} `（青） | 同 ToolStart |
| `TOOL_CALL_ARGS` | 青色 delta | 同 ToolDelta |
| `TOOL_CALL_END` | 换行 | 同 ToolEnd |
| `RUN_FINISHED` | 静默 | 同 StreamEnd |
| `RUN_ERROR` | 红色 `[流错误] {message}` | 同 StreamError |

**终端输出与改造前逐字符一致**，可复用现有 repl_stream 测试期望值（仅反序列化目标类型变化）。

---

## 六、分步实施计划

| 步骤 | 内容 | 依赖 | 验证 |
|:----:|------|:----:|------|
| 1 | 新增 `shared/schema/agui.rs` wire 类型 + 序列化单测 | 无 | `cargo test` 单测通过；JSON 示例与文档一致 |
| 2 | `RedisStreamSink` 增加 RunState + `AgentStreamEvent → AG-UI` 翻译 | 1 | 单测：输入事件序列 → 断言 PUBLISH 的载荷序列（RUN_STARTED/END 配对、runId 链、delta 直传、sequence 递增） |
| 3 | `StreamRenderer` 改为解析 AG-UI 事件渲染 | 2 | 单测 repl_stream 更新；`mas agent run "x" --conversation-id N` 终端输出与改造前一致 |
| 4 | 更新 spec/agent-contract.md + 新增 ADR-007 | 1~3 | mas-selfcheck 契约同步检查通过 |
| 5 | 集成验证 | 1~4 | `cargo test` 全量 + 实测 redis 通道载荷为 AG-UI 事件 JSON |

**Phase 2（本次不做，文档占位）**：

- `TOOL_CALL_RESULT`：工具执行结果发布（LoopEngine 工具执行阶段经 sink 发布，需 sink 增加工具执行回调接口，涉及 LoopEngine 改动）。
- **Interrupt 审批**：`PreToolUse` hook 审批改为 AG-UI Interrupt 语义——`RUN_FINISHED { outcome: { type: "interrupt", interrupts: [...] } }` 终止当前 run，用户经**新 run** 的 `resume` 回复后继续。
  需要引入双向通道（如 `agent:input:{conversation_id}`）与 LoopEngine 暂停/恢复机制（主循环改动），**单独决策**。
- `MESSAGES_SNAPSHOT` / `STATE_SNAPSHOT`：迟到订阅/断线重连重同步（需持久化消息历史）。
- `ACTIVITY_*`：成本/用量等过程展示（仅前端消费，不进模型上下文）。
- `REASONING_ENCRYPTED_VALUE`：加密推理链（配合 ZDR 场景）。
- SSE/protobuf 出口：gateway 订阅 redis 后按 AG-UI 转发，前端接官方 SDK。

---

## 七、风险与兼容

| 风险 | 说明 | 对策 |
|------|------|------|
| wire 格式破坏性变更 | 旧 `StreamEventEnvelope` 载荷不再被解析 | 消费端仅 CLI（同仓库同步改），无外部依赖；不做双写兼容，单步切换 |
| redis 不保证顺序 | 事件乱序 | `sequence` 扩展字段兜底排序；AG-UI 事件自带语义归属（messageId/toolCallId/runId），乱序可重排 |
| AG-UI 协议 0.x 演进 | 无 1.0，事件类型持续增补（如 THINKING_* → REASONING_* 迁移） | 选择**非弃用**事件（REASONING_* 而非 THINKING_*）；类型集中在 agui.rs 单点修改 |
| 消费端适配面 | 官方 SDK 期待 SSE 端点而非 redis | 本阶段 redis 通道是内部传输（载荷符合协议即可）；SSE/gateway 出口留 Phase 2 |
| 字段扩展兼容 | 自定义扩展字段是否破坏官方 SDK | 官方 schema `passthrough` 宽松匹配，扩展字段安全；CUSTOM 事件可作为正式扩展位 |
| sink run 状态泄漏 | 异常中断（StreamError/进程崩溃）后 runId 残留 | StreamError 清空；每轮 StreamStart 重建；进程崩溃后 redis 无状态（runId 仅内存），下轮自然重建 |

---

## 八、结论

AG-UI 官方事件模型与 MAS 现有 `AgentStreamEvent` **结构同构**（start/delta/end 三段式），
本次改造收敛在**一个新增 schema 文件 + sink 翻译层 + CLI 渲染适配**，比旧版"part 聚合模型"方案更简单：
无聚合状态、无 JSON 拼接解析、映射近乎逐字段直传。
redis 通道、sink 接口、语义事件全部保持，替换的只是线上载荷语法（且为官方协议格式）。
收益：web-panel/gateway 可直接对接 AG-UI 官方 SDK（TS/Python/Rust）与 CopilotKit 组件生态；
Interrupt 审批、TOOL_CALL_RESULT、会话快照为后续扩展留好协议位。
