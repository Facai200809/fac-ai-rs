# 步骤 05：ArtifactSink 装饰器

> **依赖**：步骤 01（Custom 变体）、步骤 04（ArtifactProcessor）
> **新建文件**：`agent/provider/artifact_sink.rs`
> **注册**：`agent/provider/mod.rs` 登记

## 目标

装饰器包装 `RedisStreamSink`（inner）。emit 时主流先透传，旁路通过 mpsc channel 推入独立消费 task。

## 结构

```rust
use std::sync::Arc;
use tokio::sync::mpsc;

use crate::agent::provider::artifact_processor::ArtifactProcessor;
use crate::agent::provider::StreamEventSink;
use crate::shared::schema::stream::AgentStreamEvent;

/// 产物流拦截装饰器
///
/// 包装内层 sink（RedisStreamSink），主流原样透传，旁路通过 mpsc channel
/// 异步处理，不阻塞主流。redis 发布出口仍只有内层 RedisStreamSink。
pub struct ArtifactSink {
    /// 内层 sink（唯一 redis 发布出口）
    inner: Arc<dyn StreamEventSink>,
    /// 旁路 channel sender（推入事件给独立消费 task）
    sender: mpsc::UnboundedSender<AgentStreamEvent>,
}

impl ArtifactSink {
    /// 构造 ArtifactSink 并 spawn 旁路消费 task
    ///
    /// - `inner`：被包装的内层 sink（通常是 RedisStreamSink）
    /// - `rules`：DSL 规则列表（从 DB 加载）
    pub fn new(inner: Arc<dyn StreamEventSink>, rules: Vec<ArtifactRule>) -> Self {
        let (sender, mut receiver) = mpsc::unbounded_channel();

        // spawn 旁路消费 task
        let inner_clone = inner.clone();
        tokio::spawn(async move {
            let mut processor = ArtifactProcessor::new(rules);
            while let Some(event) = receiver.recv().await {
                let customs = processor.process(&event);
                for custom in customs {
                    if let Err(e) = inner_clone.emit(custom).await {
                        tracing::warn!(error = %e, "产物事件回注失败");
                    }
                }
            }
            // sender drop → receiver.recv() 返回 None → task 自然退出
        });

        Self { inner, sender }
    }
}
```

## StreamEventSink 实现

```rust
#[async_trait::async_trait]
impl StreamEventSink for ArtifactSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        // 1. 主流：先透传（await 完即返回，毫秒级）
        self.inner.emit(event.clone()).await?;

        // 2. 旁路：推入 channel（非阻塞，纳秒级）
        let _ = self.sender.send(event);

        Ok(())
    }

    fn set_coord(&self, batch: usize, turn: usize) {
        self.inner.set_coord(batch, turn);
    }
}
```

## 关键设计点

### 主流不阻塞
- `sender.send()` 是同步方法（`UnboundedSender::send` 不 await），纳秒级完成
- 主流延迟 = `inner.emit()` 的 redis PUBLISH 时间 + 纳秒级 channel send ≈ 纯 redis 延迟

### 产物事件顺序保证
- 单消费者串行 `recv()`，FIFO 保证
- ToolStart 的处理结果一定先于 ToolDelta 的处理结果

### 生命周期
- `ArtifactSink` 被 `LoopEngine` 持有（作为 `Arc<dyn StreamEventSink>`）
- `sender` 随 `ArtifactSink` 存活；`ArtifactSink` drop → `sender` drop → `receiver.recv()` 返回 None → task 退出

### 验证点
- ArtifactSink 满足 `Send + Sync`（`Arc<dyn StreamEventSink>` + `UnboundedSender` 均 Send + Sync）
- inner 的 `set_coord` 透传，保证 batch/turn 坐标一致
- 旁路回注的 Custom 事件经 inner.emit 获得独立递增 sequence
