//! 路由注册中心。
//!
//! 将各资源 Namespace 统一挂载到 axum 主 Router 上，并注入共享 `AppState`。
//! 最后挂载全局 JWT 认证中间件（白名单路径放行，其余需携带有效 token）。
//! 新增资源时，只需在 [`build_router`] 中追加一行 `xxx::group().initialize(router)`。

use axum::Router;

use crate::gateway::handler::{
    auth, conversation, group, log, memory, message, tenant, user,
};
use axum::middleware::{from_fn, from_fn_with_state};

use crate::gateway::middleware::auth::role_auth;
use crate::gateway::middleware::jwt::jwt_auth;
use crate::gateway::AppState;

/// 构建 gateway 主 Router。
///
/// 依次挂载各资源路由组，应用 JWT 中间件，最后注入共享 `AppState`。
/// 返回的 Router 已绑定状态，可直接用于 `axum::serve`。
pub fn build_router(state: AppState) -> Router {
    let router: Router<AppState> = Router::new();
    // 认证接口：POST /auth/login（公开）
    let router = auth::group().initialize(router);
    // 各资源路由组（按模块注册）
    let router = message::group().initialize(router);
    let router = conversation::group().initialize(router);
    let router = tenant::group().initialize(router);
    let router = user::group().initialize(router);
    let router = group::group().initialize(router);
    let router = log::access::group().initialize(router);
    let router = log::agent::group().initialize(router);
    let router = memory::group().initialize(router);
    // 全局中间件链（外 → 内）：JWT 认证 → 角色鉴权 → handler
    // jwt_auth 验签后注入 AuthUser，role_auth 基于 AuthUser.role 做路径级权限控制
    let router = router.layer(from_fn(role_auth));
    let router = router.layer(from_fn_with_state(state.clone(), jwt_auth));
    router.with_state(state)
}
