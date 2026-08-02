//! 路由注册中心。
//!
//! 将各资源 Group 统一挂载到 axum 主 Router 上，并注入共享 `AppState`。
//! 最后挂载全局 JWT 认证中间件（白名单路径放行，其余需携带有效 token）。
//! 新增资源时，只需在 [`build_router`] 中追加一行 `xxx_group().initialize(router)`。

use axum::middleware::from_fn_with_state;
use axum::Router;

use crate::gateway::handler::{
    auth, conversation, group_mgr, log, memory, message, role, tenant, user,
};
use crate::gateway::middleware::jwt::jwt_auth;
use crate::gateway::AppState;

/// 构建 gateway 主 Router。
///
/// 依次挂载各资源路由组，应用 JWT 中间件，最后注入共享 `AppState`。
/// 返回的 Router 已绑定状态，可直接用于 `axum::serve`。
pub fn build_router(state: AppState) -> Router {
    let router: Router<AppState> = Router::new();
    // 认证接口：POST /auth/login（公开）
    let router = auth::auth_group().initialize(router);
    // 各资源路由组（按模块注册）
    let router = message::message_group().initialize(router);
    let router = conversation::conversation_group().initialize(router);
    let router = tenant::tenant_group().initialize(router);
    let router = user::user_group().initialize(router);
    let router = group_mgr::group_group().initialize(router);
    let router = role::role_group().initialize(router);
    let router = log::access_log_group().initialize(router);
    let router = log::agent_log_group().initialize(router);
    let router = memory::memory_group().initialize(router);
    // 全局 JWT 认证中间件（白名单路径自动放行；from_fn_with_state 注入共享状态）
    let router = router.layer(from_fn_with_state(state.clone(), jwt_auth));
    router.with_state(state)
}
