# 步骤 2：Redis 发布工具

> 文件：`src/shared/redis/publisher.rs`
> 依赖：无

---

## 目标

封装 redis `PUBLISH` 命令为类型安全的异步函数，定义 channel 命名规则，供 agent 层的 `RedisStreamSink` 调用。

---

## 模块结构

```
src/shared/redis/
├── mod.rs         ← 登记 pub mod publisher;
├── connector.rs   ← (已有) create_pool
└── publisher.rs   ← publish() + channel_name()（本步骤新增）
```

---

## 核心定义

### channel 命名规则

```rust
/// 流式事件 channel 前缀
const STREAM_CHANNEL_PREFIX: &str = "agent:stream:";

/// 构造流式事件的 redis pub/sub channel 名称
///
/// 规则：`agent:stream:{conversation_id}`
///
/// gateway 消费端订阅 `agent:stream:*` 或指定 conversation_id 的 channel，
/// 即可收到该会话的所有流式事件。
pub fn stream_channel(conversation_id: i64) -> String {
    format!("{STREAM_CHANNEL_PREFIX}{conversation_id}")
}
```

### publish 函数

```rust
use deadpool_redis::Pool;

/// 发布消息到指定 redis channel
///
/// 从连接池获取连接，执行 `PUBLISH channel message`，丢弃返回值（订阅者数量）。
/// 发布失败时返回 `anyhow::Error`，调用方决定是否 warn 或中断。
///
/// # 参数
/// - `pool`：redis 连接池（由 `connector::create_pool` 创建）
/// - `channel`：目标 channel 名称（由 `stream_channel()` 构造）
/// - `message`：消息内容（JSON 字符串）
pub async fn publish(
    pool: &Pool,
    channel: &str,
    message: &str,
) -> anyhow::Result<()> {
    // 从池获取连接
    // redis::cmd("PUBLISH").arg(channel).arg(message).query_async(&mut conn).await?
    { ... }
}
```

---

## 调用关系

```
RedisStreamSink::emit(event)
  │ envelope = StreamEventEnvelope::new(event, ...)
  │ json = serde_json::to_string(&envelope)?
  │ channel = shared::redis::publisher::stream_channel(conversation_id)
  ▼
shared::redis::publisher::publish(&pool, &channel, &json)
  │ mut conn = pool.get().await?
  │ redis::cmd("PUBLISH").arg(channel).arg(json).query_async(&mut conn).await?
  ▼
Redis Pub/Sub
```

---

## 设计要点

1. **为什么是通用 publish 而不是事件特化？**
   - `publish` 只做「发字符串到 channel」这一件事，不关心内容是事件还是其他消息
   - 事件包装（StreamEventEnvelope）和 channel 命名由上层（RedisStreamSink）负责
   - 符合单一职责，未来其他 redis pub/sub 场景（如系统通知）也可复用此函数

2. **channel 命名为什么用 `agent:stream:{conversation_id}`？**
   - `agent:` 前缀标明来源，避免与其他子系统冲突
   - `stream:` 标明事件类型
   - `{conversation_id}` 作为最后一段，gateway 可按会话精确订阅，也可用 PSUBSCRIBE `agent:stream:*` 订阅全部

3. **发布失败不 panic**
   - redis 发布失败时返回 `Err`，由 `RedisStreamSink` 决定处理策略（warn 日志不中断 loop，参考 hook 审计写入的容错策略）
   - 原因：流式事件是 UX 优化，丢失几个 chunk 不应中断 agent 核心流程

4. **为什么不封装 publish_json？**
   - `publish` 接收 `&str`，序列化由调用方完成
   - 避免引入 serde 类型约束到 redis 层（redis 层不应依赖 schema 层的类型定义，保持叶子级依赖最小）
