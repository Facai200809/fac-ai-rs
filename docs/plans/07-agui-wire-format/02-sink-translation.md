# 步骤 2：RedisStreamSink 翻译层

> 文件：`src/agent/provider/stream_sink.rs`、`src/test/unit/agui_sink.rs`、`src/test/unit/mod.rs`
> 依赖：[步骤 1](./01-agui-wire-types.md)（AguiEvent / AguiEnvelope 类型）

---

## 目标

改造 `RedisStreamSink`：在 `emit()` 内把内部语义事件 `AgentStreamEvent` 翻译为 AG-UI 事件 `AguiEnvelope` 后发布；
翻译逻辑实现为**纯函数**（`RunState::on_event`），不依赖 redis 连接，便于单测。
`StreamEventSink` trait 接口、`NoopSink`、Provider 生产端全部零改动。

---

## 模块结构

```
src/agent/provider/
└── stream_sink.rs        ← 修改：RunState + translate + RedisStreamSink 改造

src/test/unit/
├── mod.rs                ← 修改：登记 pub mod agui_sink;
└── agui_sink.rs          ← 新增：翻译单测（纯函数，不连 redis）
```

---

## 核心定义

```rust
//! 流式事件 sink 实现。
//! ...（原文件头注释保留，补充 AG-UI 翻译说明）...

use std::sync::Mutex;
use uuid::Uuid;

use crate::shared::schema::agui::{AguiEnvelope, AguiEvent, AguiOutcome};
use crate::shared::schema::stream::AgentStreamEvent;

/// 当前 run 状态（一轮推理一个 run）
///
/// `run_id` 在 StreamStart 时分配；`parent_run_id` 为上一轮 runId（首轮 None），
/// StreamEnd 后保留（供下轮血缘）、StreamError 后清空。
pub(crate) struct RunState {
    run_id: String,
    parent_run_id: Option<String>,
}

/// 翻译上下文——sink 每次 emit 提供的传输元信息
pub(crate) struct EnvelopeMeta {
    conversation_id: i64,
    session_id: String,
    turn: usize,
    sequence: u64,
}

impl RunState {
    /// 在 StreamStart 时开启新 run（分配 runId，继承上一轮血缘）
    fn begin(&mut self) { ... }

    /// 翻译一个内部事件为 AG-UI 事件列表（本期一对一，Vec 为未来扩展预留）
    ///
    /// - StreamStart → RUN_STARTED（分配 runId + parentRunId）
    /// - TextStart/Delta/End → TEXT_MESSAGE_START/CONTENT/END（meta/whole 丢弃）
    /// - ReasonStart/Delta/End → REASONING_MESSAGE_START/CONTENT/END（role: "reasoning"）
    /// - ToolStart/Delta/End → TOOL_CALL_START/ARGS/END（toolCallId = message_id）
    /// - StreamEnd → RUN_FINISHED（outcome: success + stopReason 扩展字段）
    /// - StreamError → RUN_ERROR（message=error；随后由调用方清空 run）
    pub(crate) fn on_event(
        &mut self,
        meta: &EnvelopeMeta,
        event: &AgentStreamEvent,
    ) -> Vec<AguiEnvelope> { ... }
}

/// RedisStreamSink（原结构追加 run 状态）
pub struct RedisStreamSink {
    pool: Pool,
    conversation_id: i64,
    session_id: String,
    batch: AtomicUsize,
    turn: AtomicUsize,
    sequence: AtomicU64,
    /// 当前 run 状态（单 agent 进程内串行推理，锁竞争可忽略）
    run: Mutex<Option<RunState>>,
}

#[async_trait::async_trait]
impl StreamEventSink for RedisStreamSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        // 1. sequence 递增 + 读取 batch/turn（原逻辑保留）
        // 2. 锁 run：按事件维护 RunState（StreamStart 新建 / StreamError 清空），
        //    调 RunState::on_event 得到 Vec<AguiEnvelope>
        // 3. 逐个 serde_json::to_string + publisher::publish（channel 不变）
        // 4. 发布失败返回 Err（调用方 emit_or_warn 仅 warn，不中断 loop）
        { ... }
    }

    fn set_coord(&self, batch: usize, turn: usize) { ... }  // 不变
}

/// 翻译辅助：thread_id = conversation_id 十进制字符串
fn thread_id_of(conversation_id: i64) -> String { ... }
```

关键翻译规则（映射表，与步骤 4 契约一致）：

| 内部事件 | AG-UI 事件 | 处理 |
|----------|------------|------|
| `StreamStart` | `RunStarted { thread_id, run_id, parent_run_id }` | 新建 RunState：`run_id = format!("run_{}", Uuid::new_v4())` |
| `TextStart { message_id, meta }` | `TextMessageStart { message_id, role: "assistant" }` | meta 丢弃（当前恒 None） |
| `TextDelta { message_id, delta }` | `TextMessageContent { message_id, delta }` | 直传 |
| `TextEnd { message_id, whole }` | `TextMessageEnd { message_id }` | whole 不发布 |
| `ReasonStart { message_id }` | `ReasoningMessageStart { message_id, role: "reasoning" }` | role 固定 |
| `ReasonDelta { message_id, delta }` | `ReasoningMessageContent { message_id, delta }` | 直传 |
| `ReasonEnd { message_id }` | `ReasoningMessageEnd { message_id }` | 直传 |
| `ToolStart { message_id, tool_name }` | `ToolCallStart { tool_call_id, tool_call_name }` | toolCallId = message_id |
| `ToolDelta { message_id, delta }` | `ToolCallArgs { tool_call_id, delta }` | JSON 片段原样转发，不聚合 |
| `ToolEnd { message_id }` | `ToolCallEnd { tool_call_id }` | 直传 |
| `StreamEnd { stop_reason }` | `RunFinished { thread_id, run_id, outcome: Success, stop_reason }` | stop_reason 挂扩展字段 |
| `StreamError { error }` | `RunError { message }` | 发布后清空 run（`self.run = None`） |

统一附加：每个 `AguiEnvelope` 带 `sequence`（递增）、`session_id`、`turn`（batch 内相对）。

---

## 调用关系

```
LoopEngine (不变)
   │ chat_stream(history, tools, sink)
   ▼
GenaiProvider::do_chat_stream (不变)
   │ sink.emit(AgentStreamEvent)
   ▼
RedisStreamSink::emit
   ├─ 读 sequence/batch/turn（原子）
   ├─ run.lock() → RunState::on_event(meta, event) → Vec<AguiEnvelope>   ← 纯函数，单测直测
   └─ 逐个 to_string → publisher::publish → PUBLISH agent:stream:{conv_id}
```

---

## 设计要点

1. **为什么翻译放 `stream_sink.rs` 而非 Provider**：Provider 只产语义事件（什么内容在流式），sink 负责协议编码（AG-UI 怎么表达）——职责边界与设计文档 §2 一致，生产端 `core.rs` 零改动。
2. **为什么 `RunState::on_event` 是纯函数**：可脱离 redis 直测翻译正确性（测试归口 `src/test/unit/agui_sink.rs`），无需 mock Pool；sink 内只做"取元信息 → 调翻译 → 序列化发布"。
3. **runId 用 `uuid::new_v4()` 而非雪花 ID**：`threadId`（conversation_id）已是雪花 ID 十进制串；runId 是**进程内内存态**（不进 DB），UUID 足够且与 Provider 的 message_id 生成方式一致（`uuid` crate 已在依赖，不新增）。
4. **`Mutex<Option<RunState>>` 而非无锁**：run 状态有"新建/读取/清空"跨事件序列，需要独占变更；单 agent 进程串行推理，锁竞争可忽略（设计文档 §3.4）。
5. **StreamEnd 后保留 run、StreamError 后清空 run**：parentRunId 血缘需要上一轮 runId 存活到下一轮 StreamStart；错误后清空使下轮无血缘（与设计文档一致）。`StreamError` 后即使再收到普通事件（异常顺序），`run = None` 时按防御跳过翻译并 warn。
6. **`meta` / `whole` 丢弃**：`TextStart.meta` 当前恒 None（扩展占位），`TextEnd.whole` 协议无此字段——客户端按 delta 自聚合；现有 CLI 本就只打 delta + 换行，行为不变（设计文档 §5.1）。
7. **`thread_id_of` 用 `conversation_id.to_string()`**：十进制字符串，同一会话所有轮次共享；channel 路由仍用 `publisher::stream_channel(conversation_id)` 不变。
8. **emit 失败语义不变**：发布失败返回 Err，`core.rs` 的 `emit_or_warn` 仅 warn 不中断 loop（`spec/agent-contract.md` §6 既有契约，不因换格式改变）。

---

## 验收

- `cargo test` 通过，`src/test/unit/agui_sink.rs` 覆盖：
  - 完整序列：StreamStart → TextStart/Delta/End → StreamEnd 产出 RUN_STARTED / TEXT_MESSAGE_START / CONTENT / END / RUN_FINISHED，runId 链正确（首轮 parentRunId = None，次轮 = 上一轮 runId）
  - ToolStart/Delta/End → TOOL_CALL_START/ARGS/END，toolCallId = 内部 message_id，delta 原样
  - Reason 系列 role = "reasoning"；Text role = "assistant"
  - StreamEnd 的 stop_reason 挂在扩展字段
  - StreamError → RUN_ERROR 且随后 run 清空（下一轮 StreamStart parentRunId = None）
  - sequence 随事件递增（0, 1, 2, ...）
  - `run = None` 时收到非 StreamStart 事件 → 不 panic，返回空列表或仅 warn
  - 每个 AguiEnvelope 的 JSON 与步骤 1 序列化测试形状一致
- `src/agent/provider/core.rs` 无任何 diff（生产端零改动验证）
