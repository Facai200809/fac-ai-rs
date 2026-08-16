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
use utoipa::OpenApi as OpenApiDerive;
use utoipa_swagger_ui::SwaggerUi;

use crate::gateway::handler::business::{
    auth, chat, conversation, group, log, mcp, memory, message, skill, tenant, user,
};
use crate::gateway::handler::Namespace;
use crate::gateway::middleware::auth::role_auth;
use crate::gateway::middleware::jwt::jwt_auth;
use crate::gateway::AppState;
use crate::shared::schema::agui::RunAgentInput;
use crate::shared::schema::chat::{ChatStopInput, ChatStopResponse};

/// 构建 gateway 主 Router。
///
/// 依次挂载各资源路由组，合并 OpenAPI 文档并挂载 Swagger UI，
/// 应用中间件链，最后注入共享 `AppState`。
/// 返回的 Router 已绑定状态，可直接用于 `axum::serve`。
pub fn build_router(state: AppState) -> Router {
    // 合并 OpenAPI 文档（先借用 namespaces 生成 spec，再消费做路由注册）
    let namespaces = namespaces();
    let openapi = build_openapi(&namespaces);

    // 注册路由
    let mut router: Router<AppState> = Router::new();
    for ns in namespaces {
        router = ns.initialize(router);
    }

    // chat 端点（SSE 流式响应，不经过 Namespace/Endpoint 框架）
    // POST /chat：AG-UI 协议入口——写 PG 队列 + 返回 SSE 流
    // POST /chat/stop：协作式停止 run（ADR-025）——幂等 JSON 受理响应
    // GET /chat/health：chat 端点可用性探测
    router = router
        .route("/chat", axum::routing::post(chat::chat_run))
        .route("/chat/stop", axum::routing::post(chat::chat_stop))
        .route("/chat/health", axum::routing::get(chat::chat_health));

    // skill 独立路由（multipart / PUT 无请求体，不经过 Endpoint 框架）
    router = router
        .route("/skill/upload", axum::routing::post(skill::upload_skill))
        .route("/skill/{id}/enable", axum::routing::put(skill::enable_skill))
        .route("/skill/{id}/disable", axum::routing::put(skill::disable_skill));

    // mcp 独立路由（PUT 无请求体 / inspect 需 Extension）
    router = router
        .route("/mcp/{id}/enable", axum::routing::put(mcp::enable_server))
        .route("/mcp/{id}/disable", axum::routing::put(mcp::disable_server))
        .route("/mcp/{id}/inspect", axum::routing::get(mcp::inspect_server));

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

/// 所有资源路由组（集中声明，便于同步维护路由与 OpenAPI 文档）。
///
/// 抽出为独立函数，供 [`build_router`] 与 CLI `gen-doc` 子命令复用，
/// 避免路由清单在多处重复声明。
pub fn namespaces() -> Vec<Namespace<AppState>> {
    vec![
        auth::group(),
        message::group(),
        conversation::group(),
        tenant::group(),
        user::group(),
        group::group(),
        log::access(),
        log::agent(),
        memory::group(),
        skill::group(),
        mcp::group(),
    ]
}

/// 合并所有 Namespace 的 OpenAPI 文档为一份完整的 spec。
///
/// 以 MAS API 作为顶层 Info，逐个 Namespace 合并 paths / components / tags。
pub fn build_openapi(namespaces: &[Namespace<AppState>]) -> utoipa::openapi::OpenApi {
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

    // /chat 与 /chat/health 绕过 Namespace 框架（SSE 流式响应），
    // 手动合并其 OpenAPI 条目，保证在线 Swagger UI 与离线 gen-doc 输出一致。
    openapi.merge(chat_openapi());

    openapi
}

// ── /chat 端点的 OpenAPI 文档（SSE 流式响应，不接入 Namespace 框架）──
//
// /chat 返回 text/event-stream，无法用标准 JSON schema 描述响应体，
// 故这里用 #[utoipa::path] 存根函数仅声明请求体与 HTTP 语义，
// 响应统一标注为 200 text/event-stream，详细事件类型见 agent-contract.md。

// chat::chat_run 的 OpenAPI 文档存根（不参与实际路由，仅用于 spec 生成）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    post,
    path = "/chat",
    tag = "chat",
    operation_id = "chat_run",
    description = "启动 agent run（AG-UI 协议入口）。将任务写入 PG 队列，返回 SSE 流桥接 Redis 事件。响应体为 text/event-stream，事件类型定义见 agent-contract.md。",
    request_body = RunAgentInput,
    responses(
        (status = 200, description = "SSE 流（AG-UI 协议事件，content-type: text/event-stream）",
         content_type = "text/event-stream"),
        (status = 400, description = "参数错误：threadId 非数字 / conversation 正在运行中"),
        (status = 401, description = "未登录或无权操作此 conversation"),
        (status = 404, description = "conversation 不存在"),
    ),
    security(("bearer_jwt" = []))
)]
fn chat_run_doc() {}

// chat::chat_health 的 OpenAPI 文档存根（不参与实际路由，仅用于 spec 生成）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    get,
    path = "/chat/health",
    tag = "chat",
    operation_id = "chat_health",
    description = "chat 端点可用性探测（前端心跳用）。",
    responses((status = 200, description = "chat 端点可用", content_type = "application/json",
               example = json!({"status": "ok"})))
)]
fn chat_health_doc() {}

// chat::chat_stop 的 OpenAPI 文档存根（不参与实际路由，仅用于 spec 生成）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    post,
    path = "/chat/stop",
    tag = "chat",
    operation_id = "chat_stop",
    description = "协作式停止 run（ADR-025）。幂等：存在未收口 job 写入取消标志返回 accepted；waiting 返回提示走 resume；已结束无副作用。",
    request_body = ChatStopInput,
    responses(
        (status = 200, description = "JSON 受理响应（status: accepted / waiting_hint / noop）",
         content_type = "application/json"),
        (status = 401, description = "未登录或无权操作此 conversation"),
        (status = 404, description = "conversation 不存在"),
        (status = 500, description = "Redis 故障——取消标志写入失败，可重试"),
    ),
    security(("bearer_jwt" = []))
)]
fn chat_stop_doc() {}

/// /chat 端点独立 OpenAPI spec——聚合上述文档存根。
#[derive(OpenApiDerive)]
#[openapi(
    paths(chat_run_doc, chat_health_doc, chat_stop_doc),
    components(schemas(RunAgentInput, ChatStopInput, ChatStopResponse)),
    tags((name = "chat", description = "AG-UI 协议入口（SSE 流式响应）+ 协作式停止"))
)]
struct ChatOpenApi;

/// 构造 /chat 端点的 OpenAPI spec（供 [`build_openapi`] 合并）。
fn chat_openapi() -> utoipa::openapi::OpenApi {
    ChatOpenApi::openapi()
}
