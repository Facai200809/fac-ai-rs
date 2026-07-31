//! Redis 连接与连接池管理模块。
//!
//! 仅在 `gateway` feature 下编译，依赖 `deadpool-redis` 提供连接池。

pub mod connector;
