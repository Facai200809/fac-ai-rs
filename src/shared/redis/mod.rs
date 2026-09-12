//! Redis 连接与连接池管理模块。
//!
//! 依赖 `deadpool-redis` 提供连接池。
//! - [`connector`]：全局单例连接池
//! - [`publisher`]：pub/sub 发布原语（流式事件通道）
//! - [`turn_stream`]：统一 Redis Stream 单 turn 事件流原语（ADR-049，订阅补发 + 实时同源）
//! - [`cancel`]：取消标志 KV 原语（ADR-025 协作式停止信号载体）

pub mod cancel;
pub mod connector;
pub mod publisher;
pub mod turn_stream;
