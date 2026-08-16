//! 产物流拦截装饰器——ArtifactSink。
//!
//! ⚠️ [DEPRECATED（ADR-028，2026-08-16）]：三段式产物事件机制已被 ADR-028 取代——
//! 产物改走 media 路径 + 单发 artifact-file-written 事件。本模块与旁路**保留不删**
//! （可回退），但 agent 启动时不再装配（agent/mod.rs / repl.rs 直连 RedisStreamSink）。
//! `agent_artifact_rules` 表数据同样保留，不再消费。
//!
//! 包装内层 sink（通常是 [`RedisStreamSink`]），主流原样透传，旁路通过
//! `tokio::sync::mpsc` channel 异步处理，不阻塞主流。
//! redis 发布出口仍只有内层 sink（ArtifactSink 本身不碰 redis）。
//!
//! # 架构
//! ```text
//! Provider chunk
//!     │
//!     ▼
//! ArtifactSink.emit(event)
//!     │
//!     ├──► inner.emit(event).await       ← 主流：透传 redis（毫秒级）
//!     │
//!     └──► sender.send(event)            ← 旁路：推入 channel（纳秒级，非阻塞）
//!               │
//!               ▼
//!         ┌──────────────────────────────────────────┐
//!         │  独立 tokio task（单消费者）               │
//!         │                                        │
//!         │  while let Some(event) = recv().await { │  ← FIFO 串行消费
//!         │      processor.process(event)           │  ← 积累解析、状态机
//!         │      for custom in customs {            │
//!         │          inner.emit(custom).await       │  ← 产物事件回注
//!         │      }                                  │
//!         │  }                                      │
//!         └──────────────────────────────────────────┘
//! ```

// 本模块整体标记废弃（ADR-028），模块内部自引用豁免编译告警
#![allow(deprecated)]


use std::sync::Arc;

use tokio::sync::mpsc;

use crate::agent::provider::artifact_processor::ArtifactProcessor;
use crate::agent::provider::StreamEventSink;
use crate::shared::schema::artifact::ArtifactRule;
use crate::shared::schema::stream::AgentStreamEvent;

/// 产物流拦截装饰器
///
/// ⚠️ [DEPRECATED（ADR-028）]：三段式产物事件机制已废弃，代码保留供回退，agent 启动时不再装配。
///
/// 包装内层 sink（RedisStreamSink），主流原样透传，旁路通过 mpsc channel
/// 异步处理，不阻塞主流。redis 发布出口仍只有内层 RedisStreamSink。
#[deprecated = "ADR-028 已废弃三段式产物事件机制，代码保留供回退"]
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

#[async_trait::async_trait]
impl StreamEventSink for ArtifactSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        // 1. 主流：先透传（await 完即返回，毫秒级）
        self.inner.emit(event.clone()).await?;

        // 2. 旁路：推入 channel（非阻塞，纳秒级）
        //    send 失败仅因 receiver 被 drop（消费 task 已退出），此时丢弃旁路事件即可
        let _ = self.sender.send(event);

        Ok(())
    }

    fn set_coord(&self, batch: usize, turn: usize) {
        self.inner.set_coord(batch, turn);
    }
}
