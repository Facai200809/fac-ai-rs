//! Gateway HTTP 服务。
//!
//! ## 目录结构
//!
//! | 子模块 | 职责 |
//! |--------|------|
//! | [`handler`] | 请求处理器：请求解析 → 调用 service → 构造响应 |
//! | [`error`] | API 统一错误类型 [`error::ApiError`]（gateway 层专用） |
//! | [`router`] | 路由注册：路径映射 + 中间件挂载 |
//! | [`service`] | 业务服务层：参数校验、事务编排、Entity ↔ DTO 转换 |
//! | [`middleware`] | 中间件：认证 / 鉴权 / 日志等 |
//!
//! ## 启动
//!
//! 通过 CLI 子命令触发：`cargo run --features gateway -- gateway`

pub mod error;
pub mod handler;
pub mod middleware;
pub mod router;
pub mod service;

/// API 统一错误类型 re-export
pub use crate::gateway::error::ApiError;

/// Gateway 服务启动入口
pub fn run() -> anyhow::Result<()> {
    tracing::info!("Gateway 服务启动（待实现）");
    Ok(())
}
