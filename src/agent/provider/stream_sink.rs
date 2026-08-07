//! 流式事件 sink 实现。
//!
//! - [`NoopSink`]：空事件 sink，丢弃所有事件（测试 / 纯内存模式）。
//! - [`RedisStreamSink`]：基于 redis pub/sub 的流式事件 sink（生产环境）。
//!
//! `RedisStreamSink` 在 emit 时把内部语义事件（[`AgentStreamEvent`]）翻译为
//! AG-UI wire 事件（[`AguiEnvelope`]）后发布；翻译逻辑在 [`RunState::on_event`]（纯函数，可单测）。

// selfcheck:ignore-coverage

use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::Mutex;

use deadpool_redis::Pool;
use uuid::Uuid;

use crate::agent::provider::StreamEventSink;
use crate::shared::redis::publisher;
use crate::shared::schema::agui::{AguiEnvelope, AguiEvent, AguiOutcome};
use crate::shared::schema::stream::AgentStreamEvent;

/// 空事件 sink——丢弃所有事件（测试 / 纯内存模式使用）
///
/// LoopEngine 在纯内存模式（`conversation_id == None`）下使用此 sink，
/// 统一走 `chat_stream` 路径，无需条件分支。
pub struct NoopSink;

#[async_trait::async_trait]
impl StreamEventSink for NoopSink {
    async fn emit(&self, _event: AgentStreamEvent) -> anyhow::Result<()> {
        Ok(())
    }
}

/// 当前 run 状态（一轮推理一个 run）
///
/// - `run_id`：本轮 run ID（`run_{uuid}`），在 `on_event` 收到 StreamStart 时分配
/// - `parent_run_id`：上一轮 runId（血缘链，首轮 None）
///
/// StreamEnd 后保留（供下轮血缘）；StreamError 后由 sink 清空整个状态。
pub(crate) struct RunState {
    run_id: String,
    parent_run_id: Option<String>,
}

/// 翻译上下文——sink 每次 emit 提供的传输元信息
pub(crate) struct EnvelopeMeta {
    /// 会话 ID（雪花 ID，用于 threadId 与 channel 路由）
    pub(crate) conversation_id: i64,
    /// 运行时 session ID（UUID，扩展字段）
    pub(crate) session_id: String,
    /// 当前推理轮次（batch 内相对，ADR-006 坐标保留）
    pub(crate) turn: usize,
    /// 事件序号（全局递增，redis 乱序兜底排序）
    pub(crate) sequence: u64,
}

impl RunState {
    /// 构造空 run 状态（首轮 StreamStart 前）
    pub(crate) fn new() -> Self {
        Self {
            run_id: String::new(),
            parent_run_id: None,
        }
    }

    /// 翻译一个内部事件为 AG-UI 事件列表（本期一对一，Vec 为未来扩展预留）
    ///
    /// 映射规则（与 spec/agent-contract.md §6 一致）：
    /// - StreamStart → RUN_STARTED（分配 runId，parentRunId = 上一轮 runId）
    /// - TextStart/Delta/End → TEXT_MESSAGE_START/CONTENT/END（meta/whole 丢弃）
    /// - ReasonStart/Delta/End → REASONING_MESSAGE_START/CONTENT/END（role: "reasoning"）
    /// - ToolStart/Delta/End → TOOL_CALL_START/ARGS/END（toolCallId = message_id）
    /// - StreamEnd → RUN_FINISHED（outcome: success + stopReason 扩展字段）
    /// - StreamError → RUN_ERROR（message=error；清空由调用方执行）
    pub(crate) fn on_event(
        &mut self,
        meta: &EnvelopeMeta,
        event: &AgentStreamEvent,
    ) -> Vec<AguiEnvelope> {
        let wrap = |event: AguiEvent| AguiEnvelope {
            event,
            sequence: meta.sequence,
            session_id: Some(meta.session_id.clone()),
            turn: Some(meta.turn),
        };
        let thread_id = thread_id_of(meta.conversation_id);

        match event {
            AgentStreamEvent::StreamStart => {
                self.parent_run_id = if self.run_id.is_empty() {
                    None
                } else {
                    Some(self.run_id.clone())
                };
                self.run_id = format!("run_{}", Uuid::new_v4());
                vec![wrap(AguiEvent::RunStarted {
                    thread_id,
                    run_id: self.run_id.clone(),
                    parent_run_id: self.parent_run_id.clone(),
                })]
            }
            AgentStreamEvent::StreamEnd { stop_reason } => vec![wrap(AguiEvent::RunFinished {
                thread_id,
                run_id: self.run_id.clone(),
                outcome: AguiOutcome::Success,
                stop_reason: Some(stop_reason.clone()),
            })],
            AgentStreamEvent::StreamError { error } => vec![wrap(AguiEvent::RunError {
                message: error.clone(),
                code: None,
            })],
            AgentStreamEvent::TextStart { message_id, .. } => {
                vec![wrap(AguiEvent::TextMessageStart {
                    message_id: message_id.clone(),
                    role: "assistant".into(),
                })]
            }
            AgentStreamEvent::TextDelta { message_id, delta } => {
                vec![wrap(AguiEvent::TextMessageContent {
                    message_id: message_id.clone(),
                    delta: delta.clone(),
                })]
            }
            AgentStreamEvent::TextEnd { message_id, .. } => {
                vec![wrap(AguiEvent::TextMessageEnd {
                    message_id: message_id.clone(),
                })]
            }
            AgentStreamEvent::ReasonStart { message_id } => {
                vec![wrap(AguiEvent::ReasoningMessageStart {
                    message_id: message_id.clone(),
                    role: "reasoning".into(),
                })]
            }
            AgentStreamEvent::ReasonDelta { message_id, delta } => {
                vec![wrap(AguiEvent::ReasoningMessageContent {
                    message_id: message_id.clone(),
                    delta: delta.clone(),
                })]
            }
            AgentStreamEvent::ReasonEnd { message_id } => {
                vec![wrap(AguiEvent::ReasoningMessageEnd {
                    message_id: message_id.clone(),
                })]
            }
            AgentStreamEvent::ToolStart { message_id, tool_name } => {
                vec![wrap(AguiEvent::ToolCallStart {
                    tool_call_id: message_id.clone(),
                    tool_call_name: tool_name.clone(),
                })]
            }
            AgentStreamEvent::ToolDelta { message_id, delta } => {
                vec![wrap(AguiEvent::ToolCallArgs {
                    tool_call_id: message_id.clone(),
                    delta: delta.clone(),
                })]
            }
            AgentStreamEvent::ToolEnd { message_id } => vec![wrap(AguiEvent::ToolCallEnd {
                tool_call_id: message_id.clone(),
            })],
        }
    }
}

/// 会话线程 ID = conversation_id 的十进制字符串（同一会话所有轮次共享）
fn thread_id_of(conversation_id: i64) -> String {
    conversation_id.to_string()
}

/// 基于 redis pub/sub 的流式事件 sink
///
/// 持有 redis 连接池和会话元信息，emit 时将内部事件翻译为
/// AG-UI 事件（[`AguiEnvelope`]）序列化后发布到 `agent:stream:{conversation_id}` channel。
///
/// # 内部状态（原子操作，线程安全）
/// - `batch` / `turn`：当前推理坐标（批次 + batch 内轮次），由 LoopEngine 每轮更新
/// - `sequence`：事件序号，每次 emit 自动递增
/// - `run`：当前 run 状态（Mutex 保护；单 agent 进程内串行推理，锁竞争可忽略）
pub struct RedisStreamSink {
    /// redis 连接池
    pool: Pool,
    /// 会话 ID（雪花 ID，用于 channel 路由）
    conversation_id: i64,
    /// 运行时 session ID（UUID）
    session_id: String,
    /// 当前批次（原子更新，ADR-006；0 = 尚无输入）
    batch: AtomicUsize,
    /// 当前轮次（batch 内相对，原子更新）
    turn: AtomicUsize,
    /// 事件序号（原子递增）
    sequence: AtomicU64,
    /// 当前 run 状态（StreamStart 重建、StreamError 清空、StreamEnd 保留供下轮血缘）
    run: Mutex<Option<RunState>>,
}

impl RedisStreamSink {
    /// 构造 sink
    ///
    /// batch / turn 初始化为 0，LoopEngine 在每轮推理前调用 `set_coord()` 更新。
    pub fn new(pool: Pool, conversation_id: i64, session_id: String) -> Self {
        Self {
            pool,
            conversation_id,
            session_id,
            batch: AtomicUsize::new(0),
            turn: AtomicUsize::new(0),
            sequence: AtomicU64::new(0),
            run: Mutex::new(None),
        }
    }
}

#[async_trait::async_trait]
impl StreamEventSink for RedisStreamSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        // 1. 读取并递增 sequence，读取当前轮次
        let seq = self
            .sequence
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let turn = self.turn.load(std::sync::atomic::Ordering::Relaxed);
        let meta = EnvelopeMeta {
            conversation_id: self.conversation_id,
            session_id: self.session_id.clone(),
            turn,
            sequence: seq,
        };

        // 2. 翻译为 AG-UI 事件（锁内维护 run 状态）
        let envelopes = {
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            if run.is_none() && matches!(&event, AgentStreamEvent::StreamStart) {
                *run = Some(RunState::new());
            }
            let out = match run.as_mut() {
                Some(r) => r.on_event(&meta, &event),
                None => {
                    tracing::warn!(sequence = seq, "流式事件缺少 run 状态，跳过 AG-UI 翻译");
                    Vec::new()
                }
            };
            if matches!(&event, AgentStreamEvent::StreamError { .. }) {
                *run = None;
            }
            out
        };

        // 3. 序列化并发布（channel 与 5s 超时语义不变）
        let channel = publisher::stream_channel(self.conversation_id);
        for envelope in envelopes {
            let json = serde_json::to_string(&envelope)?;
            publisher::publish(&self.pool, &channel, &json).await?;
        }
        Ok(())
    }

    fn set_coord(&self, batch: usize, turn: usize) {
        self.batch
            .store(batch, std::sync::atomic::Ordering::Relaxed);
        self.turn
            .store(turn, std::sync::atomic::Ordering::Relaxed);
    }
}
