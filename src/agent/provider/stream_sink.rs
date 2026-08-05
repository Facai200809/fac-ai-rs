//! 流式事件 sink 实现。
//!
//! 当前包含 [`NoopSink`]——空事件 sink，丢弃所有事件。
//! 步骤 4 将在此文件新增 `RedisStreamSink`（发布到 redis pub/sub）。

use crate::agent::provider::StreamEventSink;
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
