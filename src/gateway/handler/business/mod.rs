//! 业务处理器（business handler）。
//!
//! 按 RESTful 资源拆分子模块，如 `tenant.rs` / `user.rs` / `conversation.rs` 等。
//! handler 只做请求解析 → 调用 service → 构造响应，不含业务逻辑。
//!
//! ## 与框架层的关系
//!
//! 基础设施（[`Endpoint`] / [`Namespace`] / View 生成器）位于 [`crate::gateway::handler`]，
//! 本目录下的业务模块只消费框架类型，不含框架实现。

pub mod agent;
pub mod app_key;
pub mod auth;
pub mod chat;
pub mod conversation;
pub mod group;
pub mod kb;
pub mod log;
pub mod mcp;
pub mod media;
pub mod memory;
pub mod message;
pub mod llm;
pub mod skill;
pub mod tenant;
pub mod upload;
pub mod usage;
pub mod user;
