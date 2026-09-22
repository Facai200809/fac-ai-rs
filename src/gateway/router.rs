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
    agent, auth, chat, conversation, group, llm, log, mcp, media, memory, message, skill, tenant,
    upload, user,
};
use crate::gateway::handler::Namespace;
use crate::gateway::middleware::auth::role_auth;
use crate::gateway::middleware::jwt::jwt_auth;
use crate::gateway::AppState;
use crate::shared::schema::agui::RunAgentInput;
use crate::shared::schema::chat::{
    ChatAcceptResponse, ChatStopInput, ChatStopResponse, ChatStreamQuery, UploadFileResponse,
};
use crate::shared::schema::llm::ModelOption;
use crate::shared::schema::mcp::McpApiDTO;
use crate::shared::schema::skill::{
    SkillApiDTO, SkillImportAcceptResponse, SkillPreviewResponse,
};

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

    // chat 端点（JSON 受理响应 / SSE 流式响应，不经过 Namespace/Endpoint 框架）
    // POST /chat：AG-UI 协议入口——写 PG 队列 + 返回 JSON 受理响应（纯触发，ADR-026）
    // POST /chat/stop：协作式停止 run（ADR-025）——幂等 JSON 受理响应
    // GET /chat/stream：会话事件流订阅（SSE，conversation_id 必填，ADR-026）
    // GET /chat/health：chat 端点可用性探测
    router = router
        .route("/chat", axum::routing::post(chat::chat_run))
        .route("/chat/stop", axum::routing::post(chat::chat_stop))
        .route("/chat/stream", axum::routing::get(chat::chat_stream))
        .route("/chat/health", axum::routing::get(chat::chat_health));

    // multipart/form-data 独立路由（不走 Endpoint 框架）：技能 upload / preview + 用户文件 upload。
    // 注意：axum 的 Multipart 提取器会在 with_limited_body() 处应用 DefaultBodyLimit，默认上限 2MB，
    // 上传达较大的 zip/技能包时会因超限在 field.bytes() 处报 "Error parsing `multipart/form-data` request"。
    // 故这三个 multipart 路由统一抬高 body 上限（仅作用于本子路由，不影响聊天/JSON 等其余路由）。
    // skill 的 enable / disable / visibility / create / update 均已回归框架，由 /skill Namespace 自动注册。
    let multipart_router = Router::new()
        .route("/skill/upload", axum::routing::post(skill::upload_skill))
        .route("/skill/preview", axum::routing::post(skill::preview_skill))
        // ADR-053：POST /upload/{conversation_id} 上传文件到会话工作空间 uploads/ 目录，
        // 返回 workspace 相对路径供 chat file 块引用
        .route(
            "/upload/{conversation_id}",
            axum::routing::post(upload::upload_file),
        )
        .layer(axum::extract::DefaultBodyLimit::max(100 * 1024 * 1024));
    router = router.merge(multipart_router);

    // agent 独立路由：仅 /agent/{id}/skills 与 /agent/{id}/mcps（返回 Vec 顶层列表，
    // 框架 Res 泛型不直接支持 Vec 顶层返回）。get_def / bind / unbind 均已回归框架。
    router = router
        .route(
            "/agent/{id}/skills",
            axum::routing::get(agent::list_agent_skills),
        )
        .route(
            "/agent/{id}/mcps",
            axum::routing::get(agent::list_agent_mcps),
        );

    // media 独立路由（产物文件下载，不经过 Endpoint 框架；`{*path}` 为 axum 0.8 通配段）
    // ADR-028 Q1：GET /media/{conversation_id}/{*path} 直读 conversation workspace 文件
    router = router.route(
        "/media/{conversation_id}/{*path}",
        axum::routing::get(media::get_media),
    );

    // 注：/upload/{conversation_id}（ADR-053）已并入上方 multipart_router 以统一抬高 body 上限。

    // llm 独立路由：GET /models（登录用户可见的三字段精简列表，不走 /llm 超管前缀，
    // 避免最小暴露被超管白名单误挡；返回 Vec 顶层列表，不在 /llm Namespace 挂载）
    router = router.route("/models", axum::routing::get(llm::list_model_options));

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
        agent::group(),
        llm::group(),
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

    // /chat、/chat/stream、/chat/health 绕过 Namespace 框架（JSON 受理响应 / SSE 流式响应），
    // 手动合并其 OpenAPI 条目，保证在线 Swagger UI 与离线 gen-doc 输出一致。
    openapi.merge(chat_openapi());
    // /media 同样绕过 Namespace 框架（文件下载），合并其 OpenAPI 条目。
    openapi.merge(media_openapi());
    // /skill/upload（multipart）、/agent/{id}/skills、/agent/{id}/mcps（Vec 顶层列表）
    // 均绕过 Namespace 框架，合并其 OpenAPI 条目。
    openapi.merge(fallback_openapi());

    // 附加鉴权元数据（ADR-029 方案 A，纯追加：x-auth / security / securitySchemes；
    // Swagger UI 与既有消费者零影响；MCP 侧纯读 spec 即可返回鉴权要求）
    crate::gateway::spec_auth::annotate_auth(openapi)
}

// ── /chat 端点的 OpenAPI 文档（JSON 受理响应 / SSE 流式响应，不接入 Namespace 框架）──
//
// /chat 返回 JSON 受理响应（ChatAcceptResponse）、/chat/stream 返回 text/event-stream，
// 后者无法用标准 JSON schema 描述响应体，故这里用 #[utoipa::path] 存根函数仅声明
// 请求体 / 查询参数与 HTTP 语义，响应统一标注为 200 text/event-stream，
// 详细事件类型见 agent-contract.md。

// chat::chat_run 的 OpenAPI 文档存根（不参与实际路由，仅用于 spec 生成）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    post,
    path = "/chat",
    tag = "chat",
    operation_id = "chat_run",
    description = "启动 agent run（AG-UI 协议入口，纯触发，ADR-026）。将任务写入 PG 队列，返回 JSON 受理响应（含 conversation_id / job_id）。事件订阅走 GET /chat/stream。",
    request_body = RunAgentInput,
    responses(
        (status = 200, description = "受理成功（job 入队确认）",
         body = ChatAcceptResponse, content_type = "application/json"),
        (status = 422, description = "参数错误：threadId 非数字 / conversation 正在运行中 / 有待回答的问题"),
        (status = 401, description = "未登录或无权操作此 conversation"),
        (status = 404, description = "conversation 不存在"),
    ),
    security(("bearer_jwt" = []))
)]
fn chat_run_doc() {}

// chat::chat_stream 的 OpenAPI 文档存根（不参与实际路由，仅用于 spec 生成）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    get,
    path = "/chat/stream",
    tag = "chat",
    operation_id = "chat_stream",
    description = "订阅会话事件流（SSE，ADR-026）。conversation_id 必填；建立订阅后先推送订阅就绪 RAW 事件，随后原样透传 AG-UI 事件；收到 RUN_FINISHED / RUN_ERROR 后关闭。断线后可任意重订阅（窗口内事件不补发）。",
    params(ChatStreamQuery),
    responses(
        (status = 200, description = "SSE 流（首条为订阅就绪 RAW 事件，随后为 AG-UI 协议事件，content-type: text/event-stream）",
         content_type = "text/event-stream"),
        (status = 400, description = "conversation_id 缺失（axum Query 提取器拒绝，handler 未执行）"),
        (status = 422, description = "conversation_id 非数字"),
        (status = 401, description = "未登录或无权操作此 conversation"),
        (status = 404, description = "conversation 不存在"),
    ),
    security(("bearer_jwt" = []))
)]
fn chat_stream_doc() {}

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
    paths(chat_run_doc, chat_stream_doc, chat_health_doc, chat_stop_doc),
    components(schemas(
        RunAgentInput,
        ChatAcceptResponse,
        ChatStreamQuery,
        ChatStopInput,
        ChatStopResponse
    )),
    tags((name = "chat", description = "AG-UI 协议入口（发送触发 + 事件订阅）+ 协作式停止"))
)]
struct ChatOpenApi;

/// 构造 /chat 端点的 OpenAPI spec（供 [`build_openapi`] 合并）。
fn chat_openapi() -> utoipa::openapi::OpenApi {
    ChatOpenApi::openapi()
}

// ── /media 端点的 OpenAPI 文档（文件下载，不接入 Namespace 框架）──
//
// 对齐 /chat 模式：用 #[utoipa::path] 存根函数仅声明 HTTP 语义，
// `*path` 通配段在文档中表示为 {path} 路径参数。

// media::get_media 的 OpenAPI 文档存根（不参与实际路由，仅用于 spec 生成）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    get,
    path = "/media/{conversation_id}/{path}",
    tag = "media",
    operation_id = "media_get",
    description = "下载 conversation 的 workspace 产物文件（JWT 鉴权 + 会话归属校验 + 路径越界防护 + 类型白名单）。path 为 workspace 相对路径（如 data.json），与 artifact 事件/conversation.artifacts 存储一致。",
    params(
        ("conversation_id" = i64, Path, description = "会话 ID（雪花 ID 十进制）"),
        ("path" = String, Path, description = "workspace 相对路径（可含子目录）"),
    ),
    responses(
        (status = 200, description = "产物文件内容", content_type = "application/octet-stream"),
        (status = 401, description = "未登录或无权访问此 conversation"),
        (status = 404, description = "conversation 不存在 / 路径越界 / 类型不在白名单 / 文件不存在"),
    ),
    security(("bearer_jwt" = []))
)]
fn media_get_doc() {}

/// /media 端点独立 OpenAPI spec——聚合上述文档存根。
#[derive(OpenApiDerive)]
#[openapi(
    paths(media_get_doc),
    tags((name = "media", description = "产物文件下载（GET /media/{conversation_id}/{path}）"))
)]
struct MediaOpenApi;

/// 构造 /media 端点的 OpenAPI spec（供 [`build_openapi`] 合并）。
fn media_openapi() -> utoipa::openapi::OpenApi {
    MediaOpenApi::openapi()
}

// ── 框架承载不了的接口 OpenAPI 文档 ──
//
// 以下接口无法接入 Namespace/Endpoint 框架，保留独立 axum handler，这里用
// #[utoipa::path] 存根补文档，保证在线 Swagger UI 与离线 gen-doc 输出一致：
//   * POST /skill/upload：multipart/form-data，超出 Endpoint 的 `Body: DeserializeOwned` 约束
//   * POST /skill/preview：同上（multipart，zip 预览解析）
//   * GET  /agent/{id}/skills：返回 Vec 顶层列表，框架 Res 泛型不直接支持
//   * GET  /agent/{id}/mcps：同上

// skill::upload_skill 的 OpenAPI 文档存根（multipart：无 JSON 请求体 schema）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    post,
    path = "/skill/upload",
    tag = "skill",
    operation_id = "skill_upload",
    description = "上传技能压缩包（multipart/form-data，zip 异步受理）。字段：file（单个 .zip 压缩包）+ 可选 description。立即返回 {job_id, status: accepted}，解压/校验/落库在后台 worker 异步执行，用 GET /skill/import/{id} 轮询最终状态。",
    responses(
        (status = 200, description = "受理成功（job 入队确认）", body = SkillImportAcceptResponse, content_type = "application/json"),
        (status = 422, description = "参数错误：缺 file / 非 .zip / multipart 解析失败"),
        (status = 401, description = "未登录"),
        (status = 500, description = "zip 落盘或入队失败"),
    ),
    security(("bearer_jwt" = []))
)]
fn skill_upload_doc() {}

// skill::preview_skill 的 OpenAPI 文档存根（multipart：无 JSON 请求体 schema）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    post,
    path = "/skill/preview",
    tag = "skill",
    operation_id = "skill_preview",
    description = "预览解析技能压缩包（multipart/form-data）。字段：file（单个 .zip 压缩包，必传）；update_skill_id（可选，目标目录冲突时的覆盖开关，仅作为存在性信号使用）。解压并校验后将 zip 内文件直接落盘到 {skills_dir}/{tenant_id}/{name}/，解析 SKILL.md frontmatter 返回 name / description / version / author / allowed-tools / file_count / base_dir，供前端回填创建表单；用户二次编辑确认后调 POST /skill/create（携带 base_dir）落库，免二次解析。目标目录已存在（冲突）时：携带 update_skill_id 则先删后写覆盖（避免残留旧版本文件）；未携带则 422 报错提示先更新或删除旧技能。注意：预览落盘不回收，未确认创建会残留技能文件（已知缺陷）。",
    responses(
        (status = 200, description = "解析成功，返回可回填字段", body = SkillPreviewResponse, content_type = "application/json"),
        (status = 422, description = "参数错误：缺 file / 非 .zip / 缺 SKILL.md / frontmatter 缺少 name / 文件类型不在白名单 / 路径穿越"),
        (status = 401, description = "未登录"),
        (status = 500, description = "zip 落盘或解析失败"),
    ),
    security(("bearer_jwt" = []))
)]
fn skill_preview_doc() {}

// agent::list_agent_skills 的 OpenAPI 文档存根（Vec 顶层列表响应）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    get,
    path = "/agent/{id}/skills",
    tag = "agent",
    operation_id = "agent_list_skills",
    description = "查询 agent 绑定的 skill 列表（含 id，供前端展示/解绑）。绑定集不限定租户——跨租户市场订阅的 skill 原本可属其他 owner/tenant（ADR-031 §12.2）。",
    params(
        ("id" = i64, Path, description = "Agent 定义 ID（雪花 ID 十进制）"),
    ),
    responses(
        (status = 200, description = "绑定的 skill 列表", body = Vec<SkillApiDTO>, content_type = "application/json"),
        (status = 401, description = "未登录或无权操作此 agent"),
        (status = 404, description = "agent 不存在"),
    ),
    security(("bearer_jwt" = []))
)]
fn agent_skills_get_doc() {}

// agent::list_agent_mcps 的 OpenAPI 文档存根（Vec 顶层列表响应）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    get,
    path = "/agent/{id}/mcps",
    tag = "agent",
    operation_id = "agent_list_mcps",
    description = "查询 agent 绑定的 MCP server 列表（含 id，供前端展示/解绑）。绑定仅限本租户语义已在 bind 校验保证。",
    params(
        ("id" = i64, Path, description = "Agent 定义 ID（雪花 ID 十进制）"),
    ),
    responses(
        (status = 200, description = "绑定的 MCP server 列表", body = Vec<McpApiDTO>, content_type = "application/json"),
        (status = 401, description = "未登录或无权操作此 agent"),
        (status = 404, description = "agent 不存在"),
    ),
    security(("bearer_jwt" = []))
)]
fn agent_mcps_get_doc() {}

// llm::list_model_options 的 OpenAPI 文档存根（Vec 顶层列表响应，独立路由 /models）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    get,
    path = "/models",
    tag = "llm",
    operation_id = "llm_list_model_options",
    description = "登录用户可见的精简模型列表（三字段：model_id / model_name / provider_name，ADR-033 决策 4）。供前端模型选择控件使用；不走 /llm 超管前缀。",
    responses(
        (status = 200, description = "模型选项列表", body = Vec<ModelOption>, content_type = "application/json"),
        (status = 401, description = "未登录"),
    ),
    security(("bearer_jwt" = []))
)]
fn models_list_doc() {}

// upload::upload_file 的 OpenAPI 文档存根（multipart：无 JSON 请求体 schema）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    post,
    path = "/upload/{conversation_id}",
    tag = "upload",
    operation_id = "upload_file",
    description = "上传用户文件到会话工作空间 uploads/ 目录（multipart/form-data，字段：file，单个文件）。返回 workspace 相对路径（如 uploads/report.md），前端将其放入 POST /chat 消息的 file 块（content: [{type:'file', path}]），AI 据此调 read_file 工具读取分析（ADR-053）。鉴权=JWT+会话归属（管理员豁免）；安全=扩展名白名单+越界防护+10MB 上限+重名防覆盖。",
    params(
        ("conversation_id" = i64, Path, description = "会话 ID（雪花 ID 十进制）"),
    ),
    responses(
        (status = 200, description = "上传成功，返回 workspace 相对路径", body = UploadFileResponse, content_type = "application/json"),
        (status = 422, description = "参数错误：缺文件 / 文件过大 / 扩展名不在白名单 / multipart 解析失败"),
        (status = 401, description = "未登录或无权上传到该 conversation"),
        (status = 404, description = "conversation 不存在"),
        (status = 500, description = "落盘失败（创建目录 / 写入文件）"),
    ),
    security(("bearer_jwt" = []))
)]
fn upload_file_doc() {}

/// 框架承载不了的接口独立 OpenAPI spec——聚合上述文档存根。
///
/// `skill` / `agent` tag 已由对应 Namespace 发出，这里不再重复声明，避免合并后 tags 列表出现同名重复项。
/// `llm` tag 由 /llm Namespace 发出，此处复用不重复声明。
#[derive(OpenApiDerive)]
#[openapi(
    paths(skill_upload_doc, skill_preview_doc, agent_skills_get_doc, agent_mcps_get_doc, models_list_doc, upload_file_doc),
    components(schemas(SkillImportAcceptResponse, SkillPreviewResponse, SkillApiDTO, McpApiDTO, ModelOption, UploadFileResponse))
)]
struct FallbackOpenApi;

/// 构造框架承载不了接口的 OpenAPI spec（供 [`build_openapi`] 合并）。
fn fallback_openapi() -> utoipa::openapi::OpenApi {
    FallbackOpenApi::openapi()
}
