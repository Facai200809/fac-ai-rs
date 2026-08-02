//! 工具子系统——执行接口 + 注册中心
//!
//! 对外统一出口：[`Tool`] / [`ToolContext`] / [`ToolSpec`] / [`ToolRegistry`]。
//! 消息领域的共享类型（`ContentBlock` / `ToolResult` / `ToolCall` 等）
//! 在 `shared::schema::chat`，本模块不重复定义。

/// 工具接口定义（Tool trait + ToolContext + ToolSpec）
#[path = "trait.rs"]
pub mod trait_def;

/// 工具注册中心（ToolRegistry）
pub mod registry;

pub use trait_def::{Tool, ToolContext, ToolSpec};
pub use registry::ToolRegistry;
