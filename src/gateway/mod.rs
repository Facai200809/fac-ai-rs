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

use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;

pub mod error;
pub mod handler;
pub mod middleware;
pub mod router;
pub mod service;

/// API 统一错误类型 re-export
pub use crate::gateway::error::ApiError;

// ── 应用状态 ──

/// Gateway 共享状态，在 [`run`] 中构造并注入到所有 handler。
#[derive(Clone)]
pub struct AppState {
    pub db: sea_orm::DatabaseConnection,
}

/// Gateway 服务启动入口。
///
/// 接收已校验的配置 → 连接数据库 → 构建 Router → 启动 axum HTTP 服务，
/// 阻塞运行直到服务停止。
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    let addr = format!("{}:{}", cfg.gateway.host, cfg.gateway.port);
    tracing::info!("Gateway 服务启动，准备监听 http://{addr}");

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let db = connector::connect(&cfg.database).await?;
        let state = AppState { db };
        let app = crate::gateway::router::build_router(state);

        let listener = tokio::net::TcpListener::bind(&addr).await?;
        tracing::info!("Gateway 已就绪，监听 http://{addr}");
        axum::serve(listener, app).await?;
        Ok(())
    })
}
