//! 路由注册中心。
//!
//! 将各资源 Namespace 统一挂载到 axum 主 Router 上，并注入共享 `AppState`。
//! 同时合并各 Namespace 的 OpenAPI spec，挂载 Swagger UI 文档界面。
//! 最后挂载全局 JWT 认证中间件（白名单路径放行，其余需携带有效 token）。
//! 新增资源时，只需在 [`build_router`] 的 `namespaces` 列表中追加一项。

// selfcheck:ignore-coverage

use axum::Router;
use axum::middleware::{from_fn, from_fn_with_state};
use utoipa::openapi::{InfoBuilder, OpenApiBuilder};
use utoipa_swagger_ui::SwaggerUi;

use crate::gateway::handler::business::{auth, chat, conversation, group, log, memory, message, tenant, user};
use crate::gateway::handler::Namespace;
use crate::gateway::middleware::auth::role_auth;
use crate::gateway::middleware::jwt::jwt_auth;
use crate::gateway::AppState;

/// 构建 gateway 主 Router。
///
/// 依次挂载各资源路由组，合并 OpenAPI 文档并挂载 Swagger UI，
/// 应用中间件链，最后注入共享 `AppState`。
/// 返回的 Router 已绑定状态，可直接用于 `axum::serve`。
pub fn build_router(state: AppState) -> Router {
    // 所有资源路由组（集中声明，便于同步维护路由与 OpenAPI 文档）
    let namespaces: Vec<Namespace<AppState>> = vec![
        auth::group(),
        message::group(),
        conversation::group(),
        tenant::group(),
        user::group(),
        group::group(),
        log::access(),
        log::agent(),
        memory::group(),
    ];

    // 合并 OpenAPI 文档（先借用 namespaces 生成 spec，再消费做路由注册）
    let openapi = build_openapi(&namespaces);

    // 注册路由
    let mut router: Router<AppState> = Router::new();
    for ns in namespaces {
        router = ns.initialize(router);
    }

    // chat 端点（SSE 流式响应，不经过 Namespace/Endpoint 框架）
    // POST /chat：AG-UI 协议入口——写 PG 队列 + 返回 SSE 流
    // GET /chat/health：chat 端点可用性探测
    router = router
        .route("/chat", axum::routing::post(chat::chat_run))
        .route("/chat/health", axum::routing::get(chat::chat_health));

    // Swagger UI 文档界面（/swagger-ui）+ OpenAPI JSON（/api-docs/openapi.json）
    let swagger = SwaggerUi::new("/swagger-ui")
        .url("/api-docs/openapi.json", openapi);
    let router = router.merge(swagger);

    // 全局中间件链（外 → 内）：JWT 认证 → 角色鉴权 → handler
    // jwt_auth 验签后注入 AuthUser，role_auth 基于 AuthUser.role 做路径级权限控制
    let router = router.layer(from_fn(role_auth));
    let router = router.layer(from_fn_with_state(state.clone(), jwt_auth));
    router.with_state(state)
}

/// 合并所有 Namespace 的 OpenAPI 文档为一份完整的 spec。
///
/// 以 MAS API 作为顶层 Info，逐个 Namespace 合并 paths / components / tags。
fn build_openapi(namespaces: &[Namespace<AppState>]) -> utoipa::openapi::OpenApi {
    let mut openapi = OpenApiBuilder::new()
        .info(
            InfoBuilder::new()
                .title("MAS API")
                .version("1.0.0")
                .description(Some("MAS 多租户智能体服务平台 HTTP API"))
                .build(),
        )
        .build();
    for ns in namespaces {
        openapi.merge(ns.to_openapi());
    }
    openapi
}
