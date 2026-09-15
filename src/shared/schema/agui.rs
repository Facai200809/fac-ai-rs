//! AG-UI 协议 wire 事件类型定义。
//!
//! 定义 redis 通道上的 AG-UI 事件载荷（官方协议格式，字段 camelCase）：
//! - [`AguiEvent`]：事件枚举（tagged `type`，SCREAMING_SNAKE_CASE）
//! - [`AguiOutcome`]：RUN_FINISHED 的结果枚举（success / interrupt）
//! - [`AguiEnvelope`]：事件信封（flatten 事件 + AG-UI passthrough 扩展字段）
//!
//! 本模块是纯 DTO（叶子），不引用 `stream.rs` 等任何同层模块；
//! 内部事件 → AG-UI 的翻译逻辑在 `src/agent/provider/stream_sink.rs`。

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::shared::schema::chat::ContentBlock;

/// 订阅就绪确认事件的内层 type（ADR-026）
///
/// Gateway GET /chat/stream 建立 Redis 订阅后注入的 RAW 事件内层 type，
/// 语义为「订阅已就绪，可 POST /chat 发送」——服务「先订阅后发送」时序，
/// 前端收到此事件后再 POST，确保 run 首事件（RUN_STARTED）不漏收。
///
/// 不使用 CUSTOM 事件（ADR-007 Phase 2 明确不做）与自定义响应头
/// （原生 EventSource 不可读）；RAW 为 AG-UI 标准事件（ADR-013 已有用例）。
pub const SUBSCRIPTION_READY_EVENT_TYPE: &str = "subscription-ready";

/// 构造订阅就绪确认的 RAW 事件（ADR-026）
///
/// wire 形态与 ArtifactSink 产物 RAW 事件一致（`type` 在顶层）：
/// `{ "type": "RAW", "event": { "type": "subscription-ready", "conversationId": "42" }, "source": "gateway" }`
/// `source` 固定 `"gateway"` 标识注入方（区别于 agent 侧 artifact / title 等 source）。
///
/// 就绪事件不携带 `sequence` / `sessionId` / `turn` 扩展字段——它是订阅通道的
/// 首事件（先于任何 run 事件），前端按到达顺序消费即可；若强行编 sequence 会与
/// sink 侧 `AtomicU64::new(0)` 起始序号（RUN_STARTED 为 0）冲突，破坏严格排序器。
pub fn subscription_ready_raw(conversation_id: crate::shared::schema::SnowflakeId) -> AguiEvent {
    AguiEvent::Raw {
        event: serde_json::json!({
            "type": SUBSCRIPTION_READY_EVENT_TYPE,
            "conversationId": conversation_id.to_string(),
        }),
        source: Some("gateway".into()),
    }
}

/// AG-UI 事件类型——redis 通道载荷（一条 PUBLISH = 一个事件 JSON）
///
/// 字段命名遵循官方 schema（camelCase），Rust 侧 snake_case 经 serde 映射。
/// 事件 type 为官方 SCREAMING_SNAKE_CASE 值。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE", rename_all_fields = "camelCase")]
pub enum AguiEvent {
    /// run 开始（loop 首轮 StreamStart → RUN_STARTED）
    ///
    /// AG-UI 的 "run" = 整个 loop 执行（非每轮 LLM 调用）。
    /// 一个 loop 生命周期内仅发一次 RUN_STARTED。
    RunStarted {
        /// 会话线程 ID（= conversation_id 十进制字符串）
        thread_id: String,
        /// run ID（sink 分配，每个 loop 一个；后续轮次 StreamStart 不再分配）
        run_id: String,
        /// 上一轮 run ID（血缘指针，分支/回溯场景；当前恒为 None）
        #[serde(skip_serializing_if = "Option::is_none")]
        parent_run_id: Option<String>,
    },

    /// 文本输出开始（TextStart → TEXT_MESSAGE_START；role 恒为 "assistant"）
    TextMessageStart {
        /// 本组生命周期的唯一标识（内部 message_id）
        message_id: String,
        /// 消息角色（"assistant"）
        role: String,
    },

    /// 文本增量块（TextDelta → TEXT_MESSAGE_CONTENT；delta 非空）
    TextMessageContent {
        /// 关联的 message_id
        message_id: String,
        /// 本次增量文本
        delta: String,
    },

    /// 文本输出结束（TextEnd → TEXT_MESSAGE_END；whole 协议无此字段，丢弃）
    TextMessageEnd {
        /// 关联的 message_id
        message_id: String,
    },

    /// 推理输出开始（ReasonStart → REASONING_MESSAGE_START；role 恒为 "reasoning"）
    ReasoningMessageStart {
        /// 本组生命周期的唯一标识
        message_id: String,
        /// 消息角色（"reasoning"）
        role: String,
    },

    /// 推理增量块（ReasonDelta → REASONING_MESSAGE_CONTENT）
    ReasoningMessageContent {
        /// 关联的 message_id
        message_id: String,
        /// 本次增量推理文本
        delta: String,
    },

    /// 推理输出结束（ReasonEnd → REASONING_MESSAGE_END）
    ReasoningMessageEnd {
        /// 关联的 message_id
        message_id: String,
    },

    /// 工具调用开始（ToolStart → TOOL_CALL_START；toolCallId = 内部 message_id）
    ToolCallStart {
        /// 工具调用唯一 ID（= 内部 message_id）
        tool_call_id: String,
        /// 工具名称
        tool_call_name: String,
    },

    /// 工具参数增量块（ToolDelta → TOOL_CALL_ARGS；JSON 片段原样转发）
    ToolCallArgs {
        /// 关联的 tool_call_id
        tool_call_id: String,
        /// 本次增量的参数片段（JSON 字符串片段）
        delta: String,
    },

    /// 工具调用结束（ToolEnd → TOOL_CALL_END）
    ToolCallEnd {
        /// 关联的 tool_call_id
        tool_call_id: String,
    },

    /// run 正常结束（loop 末轮 StreamEnd → RUN_FINISHED；stopReason 为扩展字段）
    ///
    /// AG-UI 的 "run" = 整个 loop 执行。一个 loop 生命周期内仅发一次 RUN_FINISHED
    /// （tool_use 轮次的 StreamEnd 被抑制；loop 引擎在结束后补发确保终态送达）。
    RunFinished {
        /// 会话线程 ID
        thread_id: String,
        /// run ID（与 RUN_STARTED 的 runId 一致）
        run_id: String,
        /// 运行结果（success = 正常完成；interrupt = 人机协同中断）
        outcome: AguiOutcome,
        /// 停止原因（MAS 内部语义，扩展字段保留原名）
        #[serde(skip_serializing_if = "Option::is_none")]
        stop_reason: Option<String>,
    },

    /// run 失败终止（StreamError → RUN_ERROR）
    ///
    /// 官方 schema 仅 { message, code? }，无 threadId/runId；
    /// 如需可在 AguiEnvelope 扩展字段补充。RUN_ERROR 后不再有更多事件。
    RunError {
        /// 错误描述
        message: String,
        /// 错误码（可选）
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },

    /// 透传外部/自定义事件（对应 AG-UI RAW；ArtifactSink 产物事件走此变体）
    Raw {
        /// 事件载荷（自由 JSON，包含自定义 type 字段）
        event: serde_json::Value,
        /// 来源标识（ArtifactSink 固定 "artifact"）
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },

    /// 工具执行结果（P2-02，一次性完整送达）
    ToolCallResult {
        /// 消息 ID（复用 toolCallId）
        message_id: String,
        /// 工具调用 ID（关联之前的 TOOL_CALL_* 序列）
        tool_call_id: String,
        /// 执行结果文本
        content: String,
        /// 角色（固定 "tool"）
        #[serde(skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },

    /// 消息历史快照（P2-04，完整对话历史一次性推送）
    MessagesSnapshot {
        /// 完整对话历史（AG-UI Message JSON 数组）
        messages: Vec<serde_json::Value>,
    },

    /// 状态快照（P2-03，完整状态替换）
    StateSnapshot {
        /// 完整状态
        snapshot: serde_json::Value,
    },

    /// 状态增量（P2-03，RFC 6902 JSON Patch）
    StateDelta {
        /// JSON Patch 操作列表
        delta: Vec<serde_json::Value>,
    },
}

/// RUN_FINISHED 的结果类型（官方 outcome 判别）
///
/// success = 正常完成；interrupt = 人机协同中断（AG-UI §4.3，P2-01）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AguiOutcome {
    /// 正常完成
    Success,
    /// 中断——等待用户决策（AG-UI §4.3 Interrupt）
    Interrupt {
        /// 中断描述列表（一个 run 可含多个并行中断）
        interrupts: Vec<AguiInterrupt>,
    },
}

/// AG-UI 中断描述（对应官方 Interrupt schema）
///
/// 当 agent 需要用户审批 / 补充输入时，`RUN_FINISHED { outcome: Interrupt }`
/// 携带此结构声明中断原因，客户端在新 run 的 `resume` 中回复。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AguiInterrupt {
    /// 关联键（MAS 内部 = tool_use_id，跨中断/恢复/幂等/审计）
    pub id: String,
    /// 中断原因：`"tool_call"` | `"input_required"` | `"confirmation"`
    pub reason: String,
    /// 人类可读提示（前端兜底展示）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 绑定的工具调用 ID（关联之前的 TOOL_CALL_* 序列）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// 期望 resume.payload 的 JSON Schema（AG-UI 官方标准字段）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_schema: Option<serde_json::Value>,
    /// 框架自定义数据（AG-UI 官方标准字段，`Record<string, any>`）
    ///
    /// MAS 透传工具调用原始参数（`SuspendedCallData.args`），前端可读取
    /// question / type / options 等字段，用于渲染单选/多选/简答 UI。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
    /// TTL（ISO-8601，过期 resume 触发 RUN_ERROR；可选）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

/// AG-UI 事件信封——事件 + 扩展字段（AG-UI `passthrough` 宽松兼容）
///
/// 序列化后为扁平 JSON（`#[serde(flatten)]`），type 字段在顶层：
/// ```json
/// { "type": "TEXT_MESSAGE_CONTENT", "messageId": "3fa8...", "delta": "你好",
///   "sequence": 2, "sessionId": "uuid-xxx", "turn": 0 }
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AguiEnvelope {
    /// AG-UI 事件（flatten 到顶层）
    #[serde(flatten)]
    pub event: AguiEvent,

    /// 事件序号（原 envelope 的全局递增序号，redis 乱序时兜底排序键）
    pub sequence: u64,

    /// 运行时 session ID（原 envelope 保留，排障用）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,

    /// 当前推理轮次（batch 内相对，ADR-006 坐标保留）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<usize>,
}

// ════════════════════════════════════════════════════════════════
// AG-UI 输入契约（RunAgentInput）——Gateway chat 端点请求体
// ════════════════════════════════════════════════════════════════

/// AG-UI 协议输入契约（RunAgentInput）——POST /chat 请求体
///
/// Gateway 接收后映射：
/// - `threadId` → conversation_id（parse i64）
/// - `messages` 末条 user 消息 → input_text
/// - `resume` 存在 → job_type = "resume"
/// - `tools` / `state` / `context` / `forwardedProps` → accepted, extra JSONB 存储
/// - `runId` / `parentRunId` → run_id_hint（agent 实际 runId 由 sink 分配）
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunAgentInput {
    /// 会话线程 ID（= conversation_id 十进制字符串）
    pub thread_id: String,
    /// 客户端建议的 runId（agent 实际 runId 由 sink 分配，此值仅存储为 hint）
    #[serde(default)]
    pub run_id: Option<String>,
    /// 上一轮 runId 血缘指针（可选，存储为 hint）
    #[serde(default)]
    pub parent_run_id: Option<String>,
    /// 共享状态（当前不消费，存储到 job.extra）
    #[serde(default)]
    pub state: Option<serde_json::Value>,
    /// 对话历史（Gateway 仅取末条 user 消息作为 input；完整历史从 DB 加载）
    pub messages: Vec<AguiMessage>,
    /// 前端注册的工具（当前不消费，服务端工具注册表为准；存储到 job.extra）
    #[serde(default)]
    pub tools: Option<Vec<serde_json::Value>>,
    /// 附加上下文（当前不消费，存储到 job.extra）
    #[serde(default)]
    pub context: Option<Vec<serde_json::Value>>,
    /// 自定义透传字段（存储到 job.extra，worker 按需消费）
    #[serde(default)]
    pub forwarded_props: Option<serde_json::Value>,
    /// 中断恢复条目（存在时走 resume 流程）
    #[serde(default)]
    pub resume: Option<Vec<ResumeEntry>>,
}

/// AG-UI 消息（ADR-053 改造：content 支持块数组，向后兼容旧纯字符串格式）
///
/// `content` 接受两种形态（serde untagged 自动分发）：
/// - 旧格式：纯字符串 `"帮我分析这个文件"` → 包装为 `[Text { text }]`
/// - 新格式：块数组 `[{type:"text",text:"..."},{type:"file",path:"uploads/xxx.md"}]` → 原样
/// 空字符串 → 空 `Vec`。缺省字段 → 空 `Vec`。
/// 用户上传文件场景：把 POST /upload 返回的相对路径放进 file 块，AI 据此调 read_file 读取。
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AguiMessage {
    /// 消息角色（user / assistant / system / ...）
    pub role: String,
    /// 消息内容块（兼容字符串 / 块数组两种 wire 形态）
    #[serde(default, deserialize_with = "deserialize_content")]
    pub content: Vec<ContentBlock>,
}

/// 兼容反序列化：`content` 既可能是旧版纯字符串，也可能是新版块数组。
fn deserialize_content<'de, D>(deserializer: D) -> Result<Vec<ContentBlock>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum ContentWrapper {
        /// 旧格式：纯字符串
        Text(String),
        /// 新格式：内容块数组
        Blocks(Vec<ContentBlock>),
    }

    Ok(match ContentWrapper::deserialize(deserializer)? {
        ContentWrapper::Text(s) if s.is_empty() => Vec::new(),
        ContentWrapper::Text(s) => vec![ContentBlock::Text { text: s }],
        ContentWrapper::Blocks(blocks) => blocks,
    })
}

/// AG-UI 中断恢复条目（对应 RUN_FINISHED.outcome.interrupts 的 resume 回复）
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResumeEntry {
    /// 关联的中断 ID（MAS 内部映射为 tool_use_id）
    pub interrupt_id: String,
    /// 恢复状态：resolved / cancelled
    pub status: String,
    /// 恢复载荷（resolved 时的用户决策内容）
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
}
