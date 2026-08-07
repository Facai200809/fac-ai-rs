//! 流式事件 sink 实现。
//!
//! - [`NoopSink`]：空事件 sink，丢弃所有事件（测试 / 纯内存模式）。
//! - [`RedisStreamSink`]：基于 redis pub/sub 的流式事件 sink（生产环境）。

// selfcheck:ignore-coverage

use std::sync::atomic::{AtomicU64, AtomicUsize};

use deadpool_redis::Pool;

use crate::agent::provider::StreamEventSink;
use crate::shared::redis::publisher;
use crate::shared::schema::stream::{AgentStreamEvent, StreamEventEnvelope};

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

/// 基于 redis pub/sub 的流式事件 sink
///
/// 持有 redis 连接池和会话元信息，emit 时将事件包装为
/// [`StreamEventEnvelope`] 序列化后发布到 `agent:stream:{conversation_id}` channel。
///
/// # 内部状态（原子操作，线程安全）
/// - `batch` / `turn`：当前推理坐标（批次 + batch 内轮次），由 LoopEngine 每轮更新
/// - `sequence`：事件序号，每次 emit 自动递增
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
        }
    }
}

#[async_trait::async_trait]
impl StreamEventSink for RedisStreamSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        // 1. 读取并递增 sequence
        let seq = self
            .sequence
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // 2. 读取当前坐标（batch + turn）
        let batch = self.batch.load(std::sync::atomic::Ordering::Relaxed);
        let turn = self.turn.load(std::sync::atomic::Ordering::Relaxed);
        // 3. 构造 envelope
        let envelope = StreamEventEnvelope::new(
            event,
            self.conversation_id,
            &self.session_id,
            batch,
            turn,
            seq,
        );
        // 4. 序列化
        let json = serde_json::to_string(&envelope)?;
        // 5. 构造 channel 并发布
        let channel = publisher::stream_channel(self.conversation_id);
        publisher::publish(&self.pool, &channel, &json).await
    }

    fn set_coord(&self, batch: usize, turn: usize) {
        self.batch
            .store(batch, std::sync::atomic::Ordering::Relaxed);
        self.turn
            .store(turn, std::sync::atomic::Ordering::Relaxed);
    }
}
