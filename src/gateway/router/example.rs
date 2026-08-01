//! 路由注册示例：演示如何将 handler 挂载到 axum Router，并集成 OpenAPI 文档。
//!
//! ## 核心模式
//!
//! 1. 每个资源模块提供自己的子路由（如 `handler::example::tenant_router()`）
//! 2. `build_router` 汇总所有子路由 → `.merge()` 到主 Router
//! 3. 中间件通过 `.layer()` 挂载到主 Router
//! 4. swagger feature 下额外挂载 SwaggerUi

use axum::Router;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

use crate::gateway::handler::example::{tenant_router, AppState};

/// 构建完整的 Gateway Router。
///
/// 使用方式（在 `gateway::run` 中）：
/// ```ignore
/// let app = build_router(app_state);
/// let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await?;
/// axum::serve(listener, app).await?;
/// ```
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .merge(tenant_router())
        // .merge(user_router())          // 后续资源在此追加
        // .merge(conversation_router())
        // .merge(memory_router())
        .with_state(state)
        // ── 中间件（从外到内执行顺序）──
        .layer(TraceLayer::new_for_http()) // 请求链路追踪
        .layer(CorsLayer::permissive())    // TODO: 生产环境替换为精确 CORS 配置
    // .layer(middleware::from_fn(auth_middleware))  // TODO: JWT 认证
    // .layer(middleware::from_fn(role_check))       // TODO: 角色鉴权（见 middleware/auth.rs）
}
