//! Agent 流式输出事件类型定义。
//!
//! 定义 agent 流式输出的内部语义事件体系：
//! - [`AgentStreamEvent`]：语义事件枚举（描述 LLM 输出的语义片段，Provider 生产端契约）
//! - [`StreamEventEnvelope`]：事件信封（内部传输元信息，保留给测试 / 历史兼容）
//!
//! 线上 redis 载荷（wire 格式）已切换为 AG-UI 事件 JSON（ADR-007），
//! 见 [`agui`](crate::shared::schema::agui) 模块；本模块类型不再直接上 wire。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::SnowflakeId;

use crate::shared::models::base;

// ════════════════════════════════════════════════════════════════
// AgentStreamEvent（语义事件枚举）
// ════════════════════════════════════════════════════════════════

/// Agent 流式输出事件——描述一轮推理过程中 LLM 输出的语义片段
///
/// 采用 start / delta / end 生命周期模式：
/// - 流级别：`StreamStart` → ... → `StreamEnd` / `StreamError`
/// - 文本：`TextStart` → `TextDelta(s)` → `TextEnd`（一个 message_id）
/// - 推理：`ReasonStart` → `ReasonDelta(s)` → `ReasonEnd`（一个 message_id）
/// - 工具：`ToolStart` → `ToolDelta(s)` → `ToolEnd`（每个工具调用一个 message_id）
///
/// # message_id 规则
/// 每组 start/delta/end 共享同一个 message_id，由 Provider 在 Start 时分配：
/// - `TextStart` / `ReasonStart`：分配新的 UUID
/// - `ToolStart`：直接使用 genai 返回的 tool_call_id（天然唯一）
///
/// 前端用 message_id 将 delta 归属到正确的 start，
/// 即使丢包或并发也能准确定位生命周期归属。
///
/// 注意：此枚举只含语义信息，传输元信息（conversation_id / turn / sequence 等）
/// 由 [`StreamEventEnvelope`] 包装补充。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentStreamEvent {
    // ── 流级别事件（无 message_id，一轮推理只有一组）──

    /// 流开始（一轮推理开始）
    StreamStart,

    /// 流正常结束（一轮推理完成）
    StreamEnd {
        /// 停止原因（end_turn / tool_use / max_tokens）
        stop_reason: String,
    },

    /// 流错误中断
    StreamError {
        /// 错误描述
        error: String,
    },

    // ── 文本内容生命周期（通用内容流载体）──

    /// 文本输出开始
    ///
    /// `meta` 为可选信封头，用于后续扩展（如 data 产物流）：
    /// - 普通 LLM 文本输出：`meta = None`
    /// - 扩展场景（如 data）：`meta = Some({"type":"data","filename":"xxx"})`
    ///
    /// 后续扩展统一走 text 系列事件 + meta 区分，不再新增 type 类型。
    TextStart {
        /// 本组生命周期的唯一标识（Provider 分配的 UUID）
        message_id: String,
        /// 可选信封头，承载扩展元信息（字段不固定，最大灵活性）
        #[serde(skip_serializing_if = "Option::is_none")]
        meta: Option<Value>,
    },

    /// 文本增量块
    TextDelta {
        /// 关联的 message_id（与 TextStart 一致）
        message_id: String,
        /// 本次增量文本
        delta: String,
    },

    /// 文本输出结束
    TextEnd {
        /// 关联的 message_id
        message_id: String,
        /// 完整文本（Provider 从聚合结果填充，前端可用于校正累积的 delta）
        #[serde(skip_serializing_if = "Option::is_none")]
        whole: Option<String>,
    },

    // ── 推理内容生命周期（如 deepseek-reasoner 的思考过程）──

    /// 推理输出开始
    ReasonStart {
        /// 本组生命周期的唯一标识（Provider 分配的 UUID）
        message_id: String,
    },

    /// 推理增量块
    ReasonDelta {
        /// 关联的 message_id
        message_id: String,
        /// 本次增量推理文本
        delta: String,
    },

    /// 推理输出结束
    ReasonEnd {
        /// 关联的 message_id
        message_id: String,
    },

    // ── 工具调用生命周期 ──

    /// 工具调用开始
    ToolStart {
        /// 本组生命周期的唯一标识（= genai 返回的 tool_call_id）
        message_id: String,
        /// 工具名称
        tool_name: String,
    },

    /// 工具调用参数增量块
    ToolDelta {
        /// 关联的 message_id
        message_id: String,
        /// 本次增量的参数片段（JSON 字符串片段）
        delta: String,
    },

    /// 工具调用结束（参数已完整）
    ToolEnd {
        /// 关联的 message_id
        message_id: String,
    },

    /// 自定义事件（翻译为 AG-UI RAW）
    ///
    /// 通用自定义通道：`source` 标识产出方（如 "artifact" / "title"），
    /// `event_type` 为事件类型，`payload` 为载荷。
    Custom {
        /// 产出方标识（如 "artifact" / "title"）
        source: String,
        /// 自定义事件 type（如 "artifact-class-plan-start" / "title-updated"）
        event_type: String,
        /// 事件载荷
        payload: Value,
    },

    // ── Phase 2 事件（P2-01~P2-04）──

    /// run 挂起（等待外部决策）—— Interrupt/Resume 人机协同（P2-01）
    ///
    /// 由 LoopEngine 在 outcome == Suspended 时发出，
    /// stream_sink 翻译为 `RUN_FINISHED { outcome: Interrupt }`。
    Suspended {
        /// 挂起的工具调用清单（shared 层 DTO，由 agent 层 SuspendedCall 转换）
        suspended_calls: Vec<SuspendedCallData>,
    },

    /// 工具执行结果（P2-02）
    ///
    /// LoopEngine 在 dispatch_tools 后经 sink 发布，
    /// stream_sink 翻译为 `TOOL_CALL_RESULT`。
    ToolResult {
        /// 工具调用 ID
        tool_call_id: String,
        /// 执行结果文本（截断后）
        content: String,
        /// 是否为错误
        is_error: bool,
    },

    /// 消息历史快照（P2-04）
    ///
    /// Worker 在 RUN_STARTED 前推送一次完整对话历史，
    /// stream_sink 翻译为 `MESSAGES_SNAPSHOT`。
    MessagesSnapshot {
        /// 完整对话历史（AG-UI Message JSON 数组）
        messages: Vec<Value>,
    },

    /// 状态快照（P2-03）
    StateSnapshot {
        /// 完整状态
        snapshot: Value,
    },

    /// 状态增量（P2-03）
    StateDelta {
        /// RFC 6902 JSON Patch 操作列表
        delta: Vec<Value>,
    },
}

impl AgentStreamEvent {
    /// 是否为增量事件（Delta 类）
    ///
    /// Delta 事件丢失少量字符/片段对用户体验影响极小，publish 失败时 warn 即可；
    /// 非 Delta 事件（Start/End/Result 等生命周期关键事件）丢失会导致前端状态机错乱，
    /// publish 失败时必须 retry。
    pub fn is_delta(&self) -> bool {
        matches!(
            self,
            AgentStreamEvent::TextDelta { .. }
                | AgentStreamEvent::ReasonDelta { .. }
                | AgentStreamEvent::ToolDelta { .. }
                | AgentStreamEvent::StateDelta { .. }
        )
    }
}

/// 挂起工具调用的传输 DTO（shared 层，不依赖 agent 层）
///
/// 与 `agent::session::SuspendedCall` 字段一一对应，
/// LoopEngine 在 emit 前做值拷贝转换（`SuspendedCall.into()`）。
///
/// 单独定义是因为 `stream.rs` 在 `shared/schema/`（叶子模块），
/// **MUST NOT** 引用 `agent` 层类型（ARCHITECTURE.md §3.2 红线）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SuspendedCallData {
    /// 对应 LLM 分配的调用 ID
    pub tool_use_id: String,
    /// 工具名称
    pub tool_name: String,
    /// 调用参数
    pub args: Value,
}

// ════════════════════════════════════════════════════════════════
// StreamEventEnvelope（事件信封）
// ════════════════════════════════════════════════════════════════

/// 流式事件信封——[`AgentStreamEvent`] + 传输元信息
///
/// 序列化后为扁平 JSON（`#[serde(flatten)]` 将 event 字段展开到顶层），
/// 便于 gateway 消费端按 `type` 字段路由处理。
///
/// # 示例序列化结果
/// ```json
/// {
///   "type": "text_delta",
///   "message_id": "a1b2c3d4-...",
///   "delta": "你好",
///   "conversation_id": 123,
///   "session_id": "uuid-xxx",
///   "batch": 1,
///   "turn": 0,
///   "sequence": 3,
///   "timestamp": 1699999999000
/// }
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamEventEnvelope {
    /// 语义事件（flatten 到顶层）
    #[serde(flatten)]
    pub event: AgentStreamEvent,

    /// 会话 ID（雪花 ID，用于 redis channel 路由）
    pub conversation_id: SnowflakeId,

    /// 运行时 session ID（UUID，用于日志追踪）
    pub session_id: String,

    /// 当前批次（从 1 起；0 = 尚未有输入，ADR-006）
    pub batch: usize,

    /// 当前推理轮次（batch 内相对，从 0 开始）
    pub turn: usize,

    /// 事件序号（同一轮内全局递增，用于前端排序）
    pub sequence: u64,

    /// 事件时间戳（毫秒）
    pub timestamp: i64,
}

impl StreamEventEnvelope {
    /// 构造事件信封
    ///
    /// 自动填充 timestamp（调用 `base::now_millis()`）。
    /// `sequence` 由调用方（StreamEventSink）维护递增。
    /// `batch` / `turn` 为当前推理坐标（ADR-006）。
    pub fn new(
        event: AgentStreamEvent,
        conversation_id: i64,
        session_id: &str,
        batch: usize,
        turn: usize,
        sequence: u64,
    ) -> Self {
        Self {
            event,
            conversation_id: conversation_id.into(),
            session_id: session_id.to_string(),
            batch,
            turn,
            sequence,
            timestamp: base::now_millis(),
        }
    }
}
