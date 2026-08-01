//! 路由注册中心。
//!
//! 将各资源 Group 统一挂载到 axum 主 Router 上，并注入共享 `AppState`。
//! 新增资源时，只需在 [`build_router`] 中追加一行 `xxx_group().initialize(router)`。

use axum::Router;

use crate::gateway::handler::message;
use crate::gateway::AppState;

/// 构建 gateway 主 Router。
///
/// 依次挂载各资源路由组，最后注入共享 `AppState`。
/// 返回的 Router 已绑定状态，可直接用于 `axum::serve`。
pub fn build_router(state: AppState) -> Router {
    let router: Router<AppState> = Router::new();
    // 消息管理：POST /message/create、GET /message/list
    let router = message::message_group().initialize(router);
    router.with_state(state)
}
