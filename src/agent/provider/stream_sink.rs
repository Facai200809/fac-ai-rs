//! 流式事件 sink 实现。
//!
//! - [`NoopSink`]：空事件 sink，丢弃所有事件（测试 / 纯内存模式）。
//! - [`RedisStreamSink`]：基于 redis pub/sub 的流式事件 sink（生产环境）。
//!
//! `RedisStreamSink` 在 emit 时把内部语义事件（[`AgentStreamEvent`]）翻译为
//! AG-UI wire 事件（[`AguiEnvelope`]）后发布；翻译逻辑在 [`RunState::on_event`]（纯函数，可单测）。

// selfcheck:ignore-coverage
// selfcheck:ignore-contract  // delta 缓冲是 sink 内部传输优化，不改变 wire 事件语义
// selfcheck:ignore-unwrap  // buf.take().expect() 均有上方 is_some_and / get_or_insert 静态保证

use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::Mutex;

use deadpool_redis::Pool;
use uuid::Uuid;

use crate::agent::provider::StreamEventSink;
use crate::shared::redis::turn_stream;
use crate::shared::schema::agui::{AguiEnvelope, AguiEvent, AguiInterrupt, AguiOutcome};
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

/// delta 缓冲阈值（按字符数，中英文每字符均算 1）
///
/// 攒满此阈值再推送一次 redis PUBLISH，减少帧数提升吞吐（字蹦太慢）。
const DELTA_FLUSH_CHARS: usize = 20;

/// 缓冲的 delta 事件类型
#[derive(Clone, Copy, PartialEq)]
enum DeltaKind {
    Text,
    Reason,
    Tool,
}

impl DeltaKind {
    /// 从 AgentStreamEvent 提取 delta 信息（非 delta 事件返回 None）
    fn from_event(event: &AgentStreamEvent) -> Option<(Self, &str, &str)> {
        match event {
            AgentStreamEvent::TextDelta { message_id, delta } => {
                Some((Self::Text, message_id.as_str(), delta.as_str()))
            }
            AgentStreamEvent::ReasonDelta { message_id, delta } => {
                Some((Self::Reason, message_id.as_str(), delta.as_str()))
            }
            AgentStreamEvent::ToolDelta { message_id, delta } => {
                Some((Self::Tool, message_id.as_str(), delta.as_str()))
            }
            _ => None,
        }
    }

    /// 重建为 AgentStreamEvent
    fn into_event(self, message_id: String, delta: String) -> AgentStreamEvent {
        match self {
            Self::Text => AgentStreamEvent::TextDelta { message_id, delta },
            Self::Reason => AgentStreamEvent::ReasonDelta { message_id, delta },
            Self::Tool => AgentStreamEvent::ToolDelta { message_id, delta },
        }
    }
}

/// 当前 run 状态（一个 loop 生命周期一个 run）
///
/// - `run_id`：run ID（`run_{uuid}`），首轮 StreamStart 分配，整个 loop 共享
/// - StreamEnd (end_turn) 后清空，下一次 loop 的首个 StreamStart 重新分配
/// - StreamError 后由 sink 清空整个 RunState（下次 StreamStart 重建）
pub(crate) struct RunState {
    run_id: String,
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
        }
    }

    /// 翻译一个内部事件为 AG-UI 事件列表（本期一对一，Vec 为未来扩展预留）
    ///
    /// **AG-UI run 生命周期 = 整个 loop 执行**（非每轮 LLM 调用）：
    /// - StreamStart（首轮，run_id 为空）→ RUN_STARTED（分配 runId，整 loop 唯一）
    /// - StreamStart（后续轮，run_id 非空）→ 抑制（同一 run 内不发重复 RUN_STARTED）
    /// - TextStart/Delta/End → TEXT_MESSAGE_START/CONTENT/END（meta/whole 丢弃）
    /// - ReasonStart/Delta/End → REASONING_MESSAGE_START/CONTENT/END（role: "reasoning"）
    /// - ToolStart/Delta/End → TOOL_CALL_START/ARGS/END（toolCallId = message_id）
    /// - StreamEnd（非 tool_use，run_id 非空）→ RUN_FINISHED + 清空 run_id（标记 run 结束）
    /// - StreamEnd（tool_use）→ 抑制（loop 继续，run 仍 active）
    /// - StreamEnd（run_id 已空）→ 抑制（RUN_FINISHED 已发或未启动，防重复）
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
                // AG-UI 的 "run" = 整个 loop 执行，不是每轮 LLM 调用。
                // 仅在首轮（run_id 为空）分配 runId 并发 RUN_STARTED；
                // 后续轮次（tool_use 循环）的 StreamStart 抑制——
                // 否则前端报 "Cannot send RUN_STARTED while a run is still active"。
                if self.run_id.is_empty() {
                    self.run_id = format!("run_{}", Uuid::new_v4());
                    vec![wrap(AguiEvent::RunStarted {
                        thread_id,
                        run_id: self.run_id.clone(),
                        parent_run_id: None,
                    })]
                } else {
                    Vec::new()
                }
            }
            AgentStreamEvent::StreamEnd { stop_reason } => {
                // 三种抑制场景：
                // 1. tool_use — loop 将继续下一轮推理，run 仍 active
                // 2. run_id 已空 — RUN_FINISHED 已发送（防重复）或 run 从未启动
                if stop_reason == "tool_use" || self.run_id.is_empty() {
                    Vec::new()
                } else {
                    // 正常结束（end_turn / max_tokens 等）：
                    // 发 RUN_FINISHED 并清空 run_id，标记 run 结束。
                    // 清空后：① 后续 StreamEnd 会被抑制（防重复）；
                    // ② 下一次 loop 的首个 StreamStart 能触发新 RUN_STARTED。
                    let finished_run_id = std::mem::take(&mut self.run_id);
                    vec![wrap(AguiEvent::RunFinished {
                        thread_id,
                        run_id: finished_run_id,
                        outcome: AguiOutcome::Success,
                        stop_reason: Some(stop_reason.clone()),
                    })]
                }
            }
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
            AgentStreamEvent::Custom { source, event_type, payload } => {
                // 构造 RAW 事件的 event 对象：合并 type + payload 字段
                let mut event = serde_json::json!({ "type": event_type });
                if let Some(obj) = payload.as_object() {
                    for (k, v) in obj {
                        event[k] = v.clone();
                    }
                }
                vec![wrap(AguiEvent::Raw {
                    event,
                    source: Some(source.clone()),
                })]
            }

            // ── Phase 2 事件（P2-01~P2-04）──

            // P2-01: Suspended → RUN_FINISHED { outcome: Interrupt }
            //
            // AG-UI 协议 reason 分类（官方 Reason taxonomy）：
            // - `input_required`：agent 需要用户输入才能继续（ask_user）
            // - `tool_call`：绑定到特定工具调用，等待审批决策（Hook Suspend 等）
            AgentStreamEvent::Suspended { suspended_calls } => {
                let interrupts: Vec<AguiInterrupt> = suspended_calls
                    .iter()
                    .map(|c| build_interrupt(c))
                    .collect();
                let finished_run_id = std::mem::take(&mut self.run_id);
                vec![wrap(AguiEvent::RunFinished {
                    thread_id,
                    run_id: finished_run_id,
                    outcome: AguiOutcome::Interrupt { interrupts },
                    stop_reason: Some("interrupt".into()),
                })]
            }

            // P2-02: ToolResult → TOOL_CALL_RESULT
            AgentStreamEvent::ToolResult {
                tool_call_id,
                content,
                is_error: _,
            } => {
                vec![wrap(AguiEvent::ToolCallResult {
                    message_id: tool_call_id.clone(),
                    tool_call_id: tool_call_id.clone(),
                    content: content.clone(),
                    role: Some("tool".into()),
                })]
            }

            // P2-04: MessagesSnapshot → MESSAGES_SNAPSHOT
            AgentStreamEvent::MessagesSnapshot { messages } => {
                vec![wrap(AguiEvent::MessagesSnapshot {
                    messages: messages.clone(),
                })]
            }

            // P2-03: StateSnapshot → STATE_SNAPSHOT
            AgentStreamEvent::StateSnapshot { snapshot } => {
                vec![wrap(AguiEvent::StateSnapshot {
                    snapshot: snapshot.clone(),
                })]
            }

            // P2-03: StateDelta → STATE_DELTA
            AgentStreamEvent::StateDelta { delta } => {
                vec![wrap(AguiEvent::StateDelta {
                    delta: delta.clone(),
                })]
            }
        }
    }
}

impl RunState {
    /// 翻译不依赖 RunState 的事件（MessagesSnapshot / StateSnapshot / StateDelta）
    ///
    /// 这些事件不需要 runId / run 状态，可以在 RUN_STARTED 之前发出。
    pub(crate) fn translate_run_independent(
        meta: &EnvelopeMeta,
        event: &AgentStreamEvent,
    ) -> Vec<AguiEnvelope> {
        let wrap = |event: AguiEvent| AguiEnvelope {
            event,
            sequence: meta.sequence,
            session_id: Some(meta.session_id.clone()),
            turn: Some(meta.turn),
        };
        match event {
            AgentStreamEvent::MessagesSnapshot { messages } => {
                vec![wrap(AguiEvent::MessagesSnapshot {
                    messages: messages.clone(),
                })]
            }
            AgentStreamEvent::StateSnapshot { snapshot } => {
                vec![wrap(AguiEvent::StateSnapshot {
                    snapshot: snapshot.clone(),
                })]
            }
            AgentStreamEvent::StateDelta { delta } => {
                vec![wrap(AguiEvent::StateDelta {
                    delta: delta.clone(),
                })]
            }
            _ => unreachable!("translate_run_independent 仅处理 run-independent 事件"),
        }
    }
}

/// 判断事件是否不依赖 RunState（非 run 生命周期事件）
///
/// MessagesSnapshot / StateSnapshot / StateDelta 可以在 RUN_STARTED 之前发出，
/// 不需要 runId / run 状态参与。
fn is_run_independent_event(event: &AgentStreamEvent) -> bool {
    matches!(
        event,
        AgentStreamEvent::MessagesSnapshot { .. }
            | AgentStreamEvent::StateSnapshot { .. }
            | AgentStreamEvent::StateDelta { .. }
    )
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
    /// delta 缓冲区（攒满 DELTA_FLUSH_CHARS 字符再推送，减少 redis pub/sub 帧数）
    delta_buf: Mutex<Option<(DeltaKind, String, String)>>,
    /// 上一次被 `clear_current_turn` 清理的 turn（ADR-051 切 turn 重建标记）
    ///
    /// - 初值 `usize::MAX`（哨兵：尚未清理过任何 turn）；
    /// - `clear_current_turn` 置 60s TTL 后把 `self.turn` 记入此处；
    /// - `publish_translated` 在 XADD 前若发现 `self.turn == last_cleared_turn`，
    ///   说明该 turn 已结束（被清理过）又有新事件 → 属于新 turn 开头，先 DEL 重建旧流。
    last_cleared_turn: AtomicUsize,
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
            delta_buf: Mutex::new(None),
            last_cleared_turn: AtomicUsize::new(usize::MAX),
        }
    }

    /// 翻译单个事件为 AG-UI wire 事件并发布到 redis（sequence 自增）
    ///
    /// 从原 emit 逻辑抽取，供 delta 缓冲 flush 和直通事件共用。
    async fn publish_translated(&self, event: &AgentStreamEvent) -> anyhow::Result<()> {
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

        let envelopes = {
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            if run.is_none() && matches!(event, AgentStreamEvent::StreamStart) {
                *run = Some(RunState::new());
            }
            // 非 run 生命周期事件（MessagesSnapshot / StateSnapshot / StateDelta）
            // 不依赖 RunState，直接翻译发布
            if is_run_independent_event(event) {
                RunState::translate_run_independent(&meta, event)
            } else {
                let out = match run.as_mut() {
                    Some(r) => r.on_event(&meta, event),
                    None => {
                        tracing::warn!(sequence = seq, "流式事件缺少 run 状态，跳过 AG-UI 翻译");
                        Vec::new()
                    }
                };
                if matches!(event, AgentStreamEvent::StreamError { .. }) {
                    *run = None;
                }
                out
            }
        };

        // ADR-049：事件出口由 pub/sub PUBLISH 改为 XADD 进单 turn 事件流；
        // 并同步维护 run_meta（首条 RUN_STARTED 时写入 runId、run 结束时删除）。
        //
        // ADR-051：切 turn 重建。若当前 turn 已被 `clear_current_turn` 清理过
        // （last_cleared_turn == 当前 turn），说明这个 turn 之前已结束、现在又产出新事件
        // → 这是新 turn 的开头：先 DEL 清掉上一个 turn 的 60s 残留流再 XADD，
        // 避免新旧 turn 混流、也避免 XADD 把旧流的短 TTL 续长导致"自然过期"失效。
        let cur_turn = turn;
        let lct = self
            .last_cleared_turn
            .load(std::sync::atomic::Ordering::Relaxed);
        if lct != usize::MAX && lct == cur_turn && !envelopes.is_empty() {
            tracing::debug!(conversation_id = self.conversation_id, turn = cur_turn, "切 turn 首发事件：DEL 重建当前 turn 事件流");
            turn_stream::del(&self.pool, self.conversation_id).await?;
            // 重建后，该 turn 不再处于"已清理"态，避免后续同 turn 事件再次误 DEL
            self.last_cleared_turn
                .store(usize::MAX, std::sync::atomic::Ordering::Relaxed);
        }

        for envelope in envelopes {
            let json = serde_json::to_string(&envelope)?;
            turn_stream::xadd(&self.pool, self.conversation_id, &json).await?;
            match &envelope.event {
                // 首条 RUN_STARTED：缓存 runId，供 gateway 订阅时构造必发的 RUN_STARTED
                AguiEvent::RunStarted { run_id, .. } => {
                    turn_stream::set_run_meta(
                        &self.pool,
                        self.conversation_id,
                        &turn_stream::RunMeta {
                            run_id: run_id.clone(),
                        },
                    )
                    .await?;
                }
                // run 结束 / 出错：run 级元数据随之清理
                AguiEvent::RunFinished { .. } | AguiEvent::RunError { .. } => {
                    turn_stream::del_run_meta(&self.pool, self.conversation_id).await?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl StreamEventSink for RedisStreamSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        // delta 事件做字符级缓冲：攒满 DELTA_FLUSH_CHARS 再推送，减少 redis 帧数
        let to_publish: Vec<AgentStreamEvent> = {
            let mut buf = self
                .delta_buf
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((kind, message_id, delta)) = DeltaKind::from_event(&event) {
                let mut events = Vec::new();
                // 缓冲区不匹配（kind 或 message_id 变了）→ 先 flush 旧的
                if buf
                    .as_ref()
                    .is_some_and(|(k, id, _)| *k != kind || id != message_id)
                {
                    // unwrap 安全：上方 is_some_and 已确认 buf 为 Some
                    let (k, id, text) = buf.take().expect("上方 is_some_and 保证 Some");
                    events.push(k.into_event(id, text));
                }
                // 追加到缓冲区
                let entry = buf.get_or_insert((kind, message_id.to_string(), String::new()));
                entry.2.push_str(delta);
                // 满 DELTA_FLUSH_CHARS 字符 → flush
                if entry.2.chars().count() >= DELTA_FLUSH_CHARS {
                    // unwrap 安全：entry 来自上方 get_or_insert，buf 必为 Some
                    let (k, id, text) = buf.take().expect("get_or_insert 保证 Some");
                    events.push(k.into_event(id, text));
                }
                events
            } else {
                // 非 delta 事件 → 先 flush 残留缓冲，再直通发布原事件
                let mut events = Vec::new();
                if let Some((k, id, text)) = buf.take() {
                    events.push(k.into_event(id, text));
                }
                events.push(event);
                events
            }
        };

        for ev in to_publish {
            self.publish_translated(&ev).await?;
        }
        Ok(())
    }

    fn set_coord(&self, batch: usize, turn: usize) {
        self.batch
            .store(batch, std::sync::atomic::Ordering::Relaxed);
        self.turn
            .store(turn, std::sync::atomic::Ordering::Relaxed);
    }

    /// turn 已落库提交：将当前单 turn 事件流置 60s 短 TTL 自然过期（ADR-051）
    ///
    /// 替代原先的立即 DEL：给 gateway XREAD 留出读走 turn 末尾收尾事件
    /// （tool-call-result / tool-call-end）的窗口，避免被 DEL 抢占而吞事件。
    /// 下一个 turn 的首个事件发布前会先 DEL 重建（见 [`RedisStreamSink::publish_translated`]），
    /// 隔离已结束 turn、防 TTL 被新 turn XADD 续期导致混流。
    async fn clear_current_turn(&self) -> anyhow::Result<()> {
        turn_stream::set_expire(
            &self.pool,
            self.conversation_id,
            turn_stream::TURN_TTL_EXPIRE_SECS,
        )
        .await?;
        // 记录本次被清理的 turn，供 publish_translated 识别"新 turn 首个事件"以 DEL 重建
        self.last_cleared_turn
            .store(self.turn.load(std::sync::atomic::Ordering::Relaxed), std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
}

// ════════════════════════════════════════════════════════════════
// Interrupt 翻译辅助函数
// ════════════════════════════════════════════════════════════════

/// 将 [`SuspendedCallData`] 翻译为 [`AguiInterrupt`]。
///
/// 按 AG-UI 官方 Reason taxonomy 分类：
/// - `ask_user` → `input_required`（agent 需要用户输入才能继续）。
///   官方语义下 `input_required` **不应**设置 `toolCallId`（该字段语义为绑定
///   tool_call 中断的审计链路——恢复时跳过 ToolCallStart/Args/End 直发
///   ToolCallResult；ask_user 不属于此场景）。
///   message = question 文本，responseSchema 由 [`build_ask_user_response_schema`] 按类型生成。
/// - 其他工具 → `tool_call`（绑定到特定工具调用，等待审批决策），`toolCallId` must be set。
///
/// 所有中断均通过官方标准字段 `metadata` 透传工具原始参数。
fn build_interrupt(c: &crate::shared::schema::stream::SuspendedCallData) -> AguiInterrupt {
    if c.tool_name == "ask_user" {
        let question = c
            .args
            .get("question")
            .and_then(|v| v.as_str())
            .unwrap_or("等待用户输入");
        AguiInterrupt {
            id: c.tool_use_id.clone(),
            reason: "input_required".into(),
            message: Some(question.to_string()),
            tool_call_id: None, // input_required 不绑定工具审计链路
            response_schema: Some(build_ask_user_response_schema(&c.args)),
            metadata: Some(c.args.clone()),
            expires_at: None,
        }
    } else {
        AguiInterrupt {
            id: c.tool_use_id.clone(),
            reason: "tool_call".into(),
            message: Some(format!("工具「{}」等待审批", c.tool_name)),
            tool_call_id: Some(c.tool_use_id.clone()),
            response_schema: None,
            metadata: Some(c.args.clone()),
            expires_at: None,
        }
    }
}

/// 根据 `ask_user` 工具参数生成 `responseSchema`（AG-UI 官方标准字段）。
///
/// 提问类型与 schema 映射：
/// - `single_select`：`{ type: "string", enum: [...] }`——单选
/// - `multi_select`：`{ type: "array", items: { type: "string", enum: [...] } }`——多选
/// - `text`（默认）：`{ type: "string" }`——简答
fn build_ask_user_response_schema(args: &serde_json::Value) -> serde_json::Value {
    let options: Vec<&serde_json::Value> = args["options"]
        .as_array()
        .filter(|o| !o.is_empty())
        .map(|o| o.iter().collect())
        .unwrap_or_default();

    match args["type"].as_str().unwrap_or("text") {
        "single_select" if !options.is_empty() => {
            serde_json::json!({ "type": "string", "enum": options })
        }
        "multi_select" if !options.is_empty() => {
            serde_json::json!({
                "type": "array",
                "items": { "type": "string", "enum": options }
            })
        }
        _ => {
            serde_json::json!({ "type": "string" })
        }
    }
}
