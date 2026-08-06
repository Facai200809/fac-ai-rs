//! Redis pub/sub 发布工具。
//!
//! 封装 redis `PUBLISH` 命令为类型安全的异步函数，定义流式事件 channel 命名规则。
//! 供 agent 层的 `RedisStreamSink` 调用，将流式事件发布到 redis pub/sub 通道。
//!
//! 设计原则：`publish` 是通用的字符串发布函数，不关心消息内容；
//! 事件包装（`StreamEventEnvelope`）和 channel 命名由上层负责。

use deadpool_redis::Pool;

/// 流式事件 channel 前缀
const STREAM_CHANNEL_PREFIX: &str = "agent:stream:";

/// 构造流式事件的 redis pub/sub channel 名称
///
/// 规则：`agent:stream:{conversation_id}`
///
/// gateway 消费端订阅 `agent:stream:*` 或指定 conversation_id 的 channel，
/// 即可收到该会话的所有流式事件。
///
/// # 示例
/// ```ignore
/// use crate::shared::redis::publisher::stream_channel;
///
/// let channel = stream_channel(42);
/// assert_eq!(channel, "agent:stream:42");
/// ```
pub fn stream_channel(conversation_id: i64) -> String {
    format!("{STREAM_CHANNEL_PREFIX}{conversation_id}")
}

/// 发布消息到指定 redis channel
///
/// 从连接池获取连接，执行 `PUBLISH channel message`，丢弃返回值（订阅者数量）。
/// 发布失败时返回 `anyhow::Error`，调用方决定是否 warn 或中断。
///
/// # 参数
/// - `pool`：redis 连接池（由 [`connector::create_pool`](crate::shared::redis::connector::create_pool) 创建）
/// - `channel`：目标 channel 名称（由 [`stream_channel`] 构造）
/// - `message`：消息内容（JSON 字符串）
///
/// # 示例
/// ```ignore
/// use crate::shared::redis::publisher::{publish, stream_channel};
///
/// let channel = stream_channel(42);
/// publish(&pool, &channel, "{\"type\":\"text_delta\"}").await?;
/// ```
pub async fn publish(pool: &Pool, channel: &str, message: &str) -> anyhow::Result<()> {
    let fut = async {
        let mut conn = pool.get().await?;
        redis::cmd("PUBLISH")
            .arg(channel)
            .arg(message)
            .query_async::<()>(&mut conn)
            .await?;
        Ok::<_, anyhow::Error>(())
    };
    // 超时保护：远程 Redis 网络慢/闪断时，等待上限 5s（默认 30s 会拖垮调用方）
    tokio::time::timeout(std::time::Duration::from_secs(5), fut)
        .await
        .map_err(|_| anyhow::anyhow!("Redis PUBLISH 超时（5s）"))?
}
