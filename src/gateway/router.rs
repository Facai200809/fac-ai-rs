//! 路由注册中心。
//!
//! 将各资源 Namespace 统一挂载到 axum 主 Router 上，并注入共享 `AppState`。
//! 同时合并各 Namespace 的 OpenAPI spec，挂载 Swagger UI 文档界面。
//! 最后挂载全局 JWT 认证中间件（白名单路径放行，其余需携带有效 token）。
//! 新增资源时，只需在 [`namespaces`] 列表中追加一项。
//!
//! ## 装配参数化（ADR-057 决策 6）
//!
//! [`build_router_with`] 是**唯一实现**，[`build_router`] 只是它的全量薄封装。
//! 装配清单由 [`RouterAssembly`] 表达，开放面（`fac open-gateway`）用
//! [`RouterAssembly::open_subset`]：管理面 Namespace 在该进程里**物理不存在**
//! （不是被中间件过滤掉），这是「不挂载而非过滤」的落地方式。
//!
//! ## 对外开放面的唯一事实源（ADR-057 决策 4）
//!
//! [`OPEN_ENDPOINTS`] 是「开放了什么」的唯一定义：路由装配（经
//! [`RouterAssembly::open_subset`] 派生的白名单）、OpenAPI 生成（[`build_openapi_open`]）、
//! 测试断言三处都读它。新增条目等于扩大公网攻击面，须走决策流程。

// selfcheck:ignore-coverage

use axum::Json;
use axum::Router;
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use utoipa::OpenApi as OpenApiDerive;
use utoipa::openapi::extensions::Extensions;
use utoipa::openapi::path::{PathItem, PathsMap};
use utoipa::openapi::{InfoBuilder, OpenApiBuilder};
use utoipa_swagger_ui::SwaggerUi;

use crate::gateway::handler::Namespace;
use crate::gateway::handler::business::{
    agent, app_key, auth, chat, conversation, group, llm, log, mcp, media, memory, message, skill,
    tenant, upload, user,
};
use crate::gateway::middleware::auth::role_auth;
use crate::gateway::middleware::jwt::jwt_auth;
use crate::gateway::middleware::tenant_key::tenant_key_auth;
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

// ── 对外开放面（ADR-057 决策 4）──

/// 开放子集清单（ADR-057 决策 4 的**唯一事实源**）。
///
/// 路径为**不含 `/open/v1` 前缀**的形式，与进程内实际路由一致。
/// 路由装配、OpenAPI 生成、测试断言三处都读它——「开放了什么」只有一个地方可改。
///
/// ⚠️ 本清单即「对外开放面」的定义。新增条目等于扩大公网攻击面，须走决策流程。
pub const OPEN_ENDPOINTS: &[(&str, &str)] = &[
    ("POST", "/conversation/create"), // 会话管理（决策 4）
    ("GET", "/conversation/list"),
    ("GET", "/conversation/{id}"), // 详情：依赖 ADR-059 的归属校验（决策 10）
    ("POST", "/chat"),             // 对话主链路
    ("GET", "/chat/stream"),
    ("POST", "/chat/stop"),
    ("GET", "/media/{conversation_id}/{*path}"), // 产物下载（决策 4）
    ("POST", "/upload/{conversation_id}"),       // 文件上传（决策 4）
];

/// `/conversation` 的端点白名单（从 [`OPEN_ENDPOINTS`] 派生，剥掉 Namespace 前缀）。
///
/// 不手写第二份清单：白名单若另写一份，「开放了什么」就出现两个可改点，
/// 且两者漂移时（多开放一个端点）不会有任何编译或测试提示。
fn conversation_whitelist() -> Vec<(&'static str, &'static str)> {
    const PREFIX: &str = "/conversation";
    OPEN_ENDPOINTS
        .iter()
        .filter_map(|(method, path)| {
            (*path)
                .strip_prefix(PREFIX)
                .map(|rest| (*method, rest))
        })
        .collect()
}

/// 路径归一化：消除「路由通配符写法」与「OpenAPI 路径参数写法」的差异。
///
/// `/media/{conversation_id}/{*path}`（axum 0.8 通配段）与
/// `/media/{conversation_id}/{path}`（OpenAPI path 参数）指向同一端点，
/// 比对与过滤前统一剥掉 `*`。不做归一化的后果不是报错，而是**静默丢文档**
/// （过滤不中 → spec 里没有 `/media` 条目）。
pub(crate) fn normalize_route_path(p: &str) -> String {
    p.replace("{*", "{")
}

// ── 装配配置 ──

/// 路由装配配置（ADR-057 决策 6：把装配参数化，而非新增一个函数照抄一遍）。
///
/// 用 `Vec` 而非 `HashSet`：装配清单需要**可打印、可断言、稳定有序**（测试要逐条比对），
/// 且数量是个位数——`HashSet` 的查找优势毫无价值，却丢掉确定性。
#[derive(Clone, Debug)]
pub struct RouterAssembly {
    /// 挂载的 Namespace 子集；`None` = 全部（[`namespaces`] 的结果，并经 `endpoint_whitelist` 过滤）
    pub namespaces: Option<Vec<Namespace<AppState>>>,
    /// 每个 Namespace 的端点白名单：`(namespace 路径前缀, [(method, path)])`；
    /// 未列出的 Namespace 全部端点都挂载
    pub endpoint_whitelist: Vec<(&'static str, Vec<(&'static str, &'static str)>)>,
    /// 是否挂 `/chat` `/chat/stop` `/chat/stream`
    pub chat: bool,
    /// 是否挂 `/chat/health`。
    ///
    /// 与 `chat` 分开：它是**内部前端心跳探测**端点（ADR-057 决策 4 的开放清单不含它）。
    /// 开放面需要的是独立健康检查（见 [`build_open_router`] 的 `/open/v1/health`），
    /// 二者合一会导致「探测端点需要携带 key」，运维监控反而更差。
    pub chat_health: bool,
    /// 是否挂 `/skill/upload` `/skill/preview`（skill multipart 组）
    pub skill_multipart: bool,
    /// 是否挂 `/upload/{conversation_id}`（用户文件上传）
    pub user_upload: bool,
    /// 是否挂 `/agent/{id}/skills` `/agent/{id}/mcps`
    pub agent_extras: bool,
    /// 是否挂 `/media/{conversation_id}/{*path}`
    pub media: bool,
    /// 是否挂 `/models`
    pub models: bool,
    /// 是否挂 Swagger UI + `/api-docs/openapi.json`
    pub swagger: bool,
    /// 是否挂全局中间件（`jwt_auth` + `role_auth`）
    pub global_auth_layer: bool,
}

impl RouterAssembly {
    /// 全量装配（与参数化改造前的 `build_router` 行为逐字一致）。
    pub fn full() -> Self {
        Self {
            namespaces: None,
            endpoint_whitelist: Vec::new(),
            chat: true,
            chat_health: true,
            skill_multipart: true,
            user_upload: true,
            agent_extras: true,
            media: true,
            models: true,
            swagger: true,
            global_auth_layer: true,
        }
    }

    /// 开放子集装配（ADR-057 决策 4 的清单）。
    ///
    /// `global_auth_layer = false`：开放面用**独立认证中间件**（`tenant_key_auth`），
    /// 不落进既有 JWT 层。`swagger = false`：把接口地图挂到公网等于给扫描者导航。
    pub fn open_subset() -> Self {
        Self {
            namespaces: Some(vec![conversation::group()]),
            endpoint_whitelist: vec![("/conversation", conversation_whitelist())],
            chat: true,
            chat_health: false,
            skill_multipart: false,
            user_upload: true,
            agent_extras: false,
            media: true,
            models: false,
            swagger: false,
            global_auth_layer: false,
        }
    }
}

/// 构建 gateway 主 Router（内部通道，行为与参数化改造前一致）。
///
/// 保留为薄封装：既有调用点与既有测试无需改动，降低回归面。
pub fn build_router(state: AppState) -> Router {
    build_router_with(state, RouterAssembly::full())
}

/// 按装配配置构建 Router（开放子集与内部面共用同一实现）。
pub fn build_router_with(state: AppState, assembly: RouterAssembly) -> Router {
    let namespaces = select_namespaces(&assembly);
    // swagger 关闭时不生成 spec——开放面不需要，且生成有成本
    let openapi = assembly.swagger.then(|| build_openapi(&namespaces));

    // 注册路由
    let mut router: Router<AppState> = Router::new();
    for ns in namespaces {
        router = ns.initialize(router);
    }

    // chat 端点（JSON 受理响应 / SSE 流式响应，不经过 Namespace/Endpoint 框架）
    // POST /chat：AG-UI 协议入口——写 PG 队列 + 返回 JSON 受理响应（纯触发，ADR-026）
    // POST /chat/stop：协作式停止 run（ADR-025）——幂等 JSON 受理响应
    // GET /chat/stream：会话事件流订阅（SSE，conversation_id 必填，ADR-026）
    // GET /chat/health：chat 端点可用性探测（仅内部面）
    if assembly.chat {
        router = router
            .route("/chat", post(chat::chat_run))
            .route("/chat/stop", post(chat::chat_stop))
            .route("/chat/stream", get(chat::chat_stream));
    }
    if assembly.chat_health {
        router = router.route("/chat/health", get(chat::chat_health));
    }

    // multipart/form-data 独立路由（不走 Endpoint 框架），两段**分开挂载**：
    // - skill 组：/skill/upload + /skill/preview（技能上传，开放面不暴露）
    // - user 组：/upload/{conversation_id}（用户文件上传，开放面暴露）
    // 拆开是必需的：若不拆，开放面要么连技能上传一起暴露，要么丢掉 100MB 上限
    // （用户上传大文件会因 2MB 默认上限失败）。
    if assembly.skill_multipart {
        router = router.merge(skill_multipart_router());
    }
    if assembly.user_upload {
        router = router.merge(user_upload_router());
    }

    // agent 独立路由：仅 /agent/{id}/skills 与 /agent/{id}/mcps（返回 Vec 顶层列表，
    // 框架 Res 泛型不直接支持 Vec 顶层返回）。get_def / bind / unbind 均已回归框架。
    if assembly.agent_extras {
        router = router
            .route(
                "/agent/{id}/skills",
                get(agent::list_agent_skills),
            )
            .route(
                "/agent/{id}/mcps",
                get(agent::list_agent_mcps),
            );
    }

    // media 独立路由（产物文件下载，不经过 Endpoint 框架；`{*path}` 为 axum 0.8 通配段）
    // ADR-028 Q1：GET /media/{conversation_id}/{*path} 直读 conversation workspace 文件
    if assembly.media {
        router = router.route(
            "/media/{conversation_id}/{*path}",
            get(media::get_media),
        );
    }

    // llm 独立路由：GET /models（登录用户可见的三字段精简列表，不走 /llm 超管前缀，
    // 避免最小暴露被超管白名单误挡；返回 Vec 顶层列表，不在 /llm Namespace 挂载）
    if assembly.models {
        router = router.route("/models", get(llm::list_model_options));
    }

    // Swagger UI 文档界面（/swagger-ui）+ OpenAPI JSON（/api-docs/openapi.json）
    if let Some(openapi) = openapi {
        router = router.merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", openapi));
    }

    // 全局中间件链（外 → 内）：JWT 认证 → 角色鉴权 → handler
    // jwt_auth 验签后注入 AuthUser，role_auth 基于 AuthUser.role 做路径级权限控制
    if assembly.global_auth_layer {
        router = router.layer(from_fn(role_auth));
        router = router.layer(from_fn_with_state(state.clone(), jwt_auth));
    }
    router.with_state(state)
}

/// skill multipart 组（`/skill/upload` + `/skill/preview`），独立 body 上限。
///
/// 注：axum 的 Multipart 提取器会在 `with_limited_body()` 处应用 DefaultBodyLimit，
/// 默认上限 2MB，上传达较大的 zip/技能包时会因超限在 `field.bytes()` 处报
/// "Error parsing `multipart/form-data` request"，故本子路由抬高 body 上限。
fn skill_multipart_router() -> Router<AppState> {
    Router::new()
        .route("/skill/upload", post(skill::upload_skill))
        .route("/skill/preview", post(skill::preview_skill))
        .layer(axum::extract::DefaultBodyLimit::max(100 * 1024 * 1024))
}

/// 用户文件上传（`/upload/{conversation_id}`），独立 body 上限。
///
/// ADR-053：上传文件到会话工作空间 `uploads/` 目录，返回 workspace 相对路径供 chat file 块引用。
/// 上限与 skill 组同为 100MB（用户文件上传本就可能大于 2MB，ADR-053 已确认的现状）。
fn user_upload_router() -> Router<AppState> {
    Router::new()
        .route("/upload/{conversation_id}", post(upload::upload_file))
        .layer(axum::extract::DefaultBodyLimit::max(100 * 1024 * 1024))
}

/// 按装配配置选取 Namespace 列表（并施加端点白名单）。
///
/// 端点白名单以 **Namespace 路径前缀** 为键：未列出的 Namespace 全量挂载。
///
/// `pub(crate)`：`src/test/unit/router_assembly.rs` 需要直接对「选了哪些 Namespace、
/// 各自剩下哪些端点」做静态断言（比构造完整 Router 更精确，且不需要活体 DB）。
pub(crate) fn select_namespaces(assembly: &RouterAssembly) -> Vec<Namespace<AppState>> {
    let base: Vec<Namespace<AppState>> = match &assembly.namespaces {
        Some(ns) => ns.clone(),
        None => namespaces(),
    };
    base.into_iter()
        .map(|ns| {
            let prefix = ns.path_prefix;
            match assembly
                .endpoint_whitelist
                .iter()
                .find(|(p, _)| *p == prefix)
            {
                Some((_, routes)) => ns.only(routes.as_slice()),
                None => ns,
            }
        })
        .collect()
}

/// 所有资源路由组（集中声明，便于同步维护路由与 OpenAPI 文档）。
///
/// 抽出为独立函数，供 [`build_router_with`] 与 CLI `gen-doc` 子命令复用，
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
        // 租户 key 管理（ADR-057 决策 13）。必须登记在此，否则 `/app-key` 只是
        // 「Type 系统里存在、Router 上不存在」——路由不会自动挂载。
        app_key::group(),
    ]
}

// ── 开放网关 Router（ADR-057 决策 3 / 4 / 6）──

/// 构建开放网关 Router（`fac open-gateway` 专用）。
///
/// 结构（外 → 内）：
/// ```text
/// /open/v1                                  ← 独立前缀（决策 3）
/// ├── /health                                ← 免鉴权（在鉴权层之外）
/// └──（以下全部经 tenant_key_auth）
///     ├── /conversation/{create,list,{id}}   ← 复用 conversation::group().only(...)
///     ├── /chat  /chat/stop  /chat/stream    ← 复用 chat handler（不含 /chat/health）
///     ├── /media/{conversation_id}/{*path}   ← 复用 media handler
///     └── /upload/{conversation_id}          ← 复用 upload handler（独立 body 上限）
/// ```
///
/// **管理面在此进程内物理不存在**（决策 6）：`RouterAssembly::open_subset()` 只给出
/// conversation 的 3 个端点，`/user` `/llm` `/skill` `/tenant` `/mcp` `/group` `/app-key`
/// 的 handler 未被链接进该 Router。
///
/// `role_auth` 仍保留（决策 6）：外部身份恒 `role = User`，而 `/open/v1/*` 不以任何
/// 白名单前缀开头 → 恒放行，日常零成本；它的价值是将来若有人误把管理面 Namespace
/// 加进开放子集，`/user` 这类路径会在路径层被拦。**这是成本为零的兜底，不是冗余。**
pub fn build_open_router(state: AppState) -> Router {
    // 业务子集：不带全局 JWT 层、不带 Swagger
    let business = build_router_with(state.clone(), RouterAssembly::open_subset())
        // layer 顺序（外 → 内）：tenant_key_auth 先注入 AuthUser，role_auth 再据此判定
        .layer(from_fn(role_auth))
        .layer(from_fn_with_state(state.clone(), tenant_key_auth));

    // 健康检查必须在鉴权层**之外**：先对业务路由施加 layer，再 merge 一个裸的检查路由。
    // 若把 /health 放进同一 Router 再 layer，探测就需要携带 key——运维监控得管 key 分发，
    // 且 key 泄露面扩大。
    let health = Router::new()
        .route("/health", get(open_health))
        .with_state(state);

    Router::new().nest("/open/v1", business.merge(health))
}

/// 开放面健康检查（`GET /open/v1/health`，不鉴权）。
///
/// 独立于 `/chat/health`（决策 4 的开放清单不含后者）；响应体不含版本号、
/// 依赖状态等任何内部信息——公网端点不提供指纹。
async fn open_health() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok" }))
}

/// 生成开放子集 OpenAPI（路径带 `/open/v1` 前缀，交付外部平台）。
///
/// 与 [`build_open_router`] 的**实际路由逐条对应**——这是本函数存在的唯一理由：
/// 交付给外部平台的 spec 若与实际路径不一致，集成方按文档调必失败。
///
/// 做法：生成全量 spec 后按 [`OPEN_ENDPOINTS`]（归一化 + 前缀）过滤 paths——
/// **按 operation 粒度**过滤，因为同一路径可能挂着未开放的 operation
/// （`/conversation/{id}` 上同时是 GET 详情与 PUT/DELETE）。
/// 鉴权元数据改写为 `x-auth: "tenant_key"`：开放面**不认 bearer JWT**，
/// 沿用全量的 `bearer_jwt` 标注会把集成方引向错误的认证方式。
pub fn build_openapi_open() -> utoipa::openapi::OpenApi {
    let mut openapi = build_openapi(&namespaces());

    // 目标集合：(方法, 带前缀路径)
    let wanted: Vec<(String, String)> = OPEN_ENDPOINTS
        .iter()
        .map(|(method, path)| {
            (
                method.to_string(),
                format!("/open/v1{}", normalize_route_path(path)),
            )
        })
        .collect();

    let mut filtered: PathsMap<String, PathItem> = PathsMap::new();
    let mut kept_tags: Vec<String> = Vec::new();

    for (path, item) in openapi.paths.paths.iter_mut() {
        let target = format!("/open/v1{}", path.as_str());
        let mut kept = PathItem::default();
        let mut any = false;

        for (method, op) in method_operations(item) {
            let Some(op) = op else { continue };
            if !wanted.iter().any(|(m, p)| m == method && *p == target) {
                continue;
            }
            set_operation(&mut kept, method, op.clone());
            any = true;
            if let Some(tags) = &op.tags {
                for tag in tags {
                    if !kept_tags.contains(tag) {
                        kept_tags.push(tag.clone());
                    }
                }
            }
        }

        if any {
            filtered.insert(target, kept);
        }
    }

    openapi.paths.paths = filtered;

    // 只保留开放面用到的 tag，避免交付文档出现 /llm、/tenant 等无关分组
    if let Some(tags) = openapi.tags.take() {
        openapi.tags = Some(
            tags.into_iter()
                .filter(|t| kept_tags.contains(&t.name))
                .collect(),
        );
    }

    // 鉴权元数据改写为租户 key 通道（开放面不认 bearer JWT）
    for item in openapi.paths.paths.values_mut() {
        for (_, op) in method_operations(item) {
            let Some(op) = op else { continue };
            op.extensions
                .get_or_insert_with(Extensions::default)
                .insert("x-auth".to_string(), serde_json::json!("tenant_key"));
            op.security = None;
        }
    }

    openapi
}

/// 列出 `PathItem` 上的全部 operation（方法名 + 可变引用）。
///
/// 抽为函数是因为「遍历 8 个方法字段」这件事在过滤与改写两处都要做，
/// 散开写容易漏掉某个方法（漏掉即静默丢操作）。
/// 八个 `as_mut()` 是**同结构体不同字段**的借用，借阅检查器可分离处理，不冲突。
fn method_operations(
    item: &mut PathItem,
) -> [(&'static str, Option<&mut utoipa::openapi::path::Operation>); 8] {
    [
        ("GET", item.get.as_mut()),
        ("PUT", item.put.as_mut()),
        ("POST", item.post.as_mut()),
        ("DELETE", item.delete.as_mut()),
        ("PATCH", item.patch.as_mut()),
        ("OPTIONS", item.options.as_mut()),
        ("HEAD", item.head.as_mut()),
        ("TRACE", item.trace.as_mut()),
    ]
}

/// 把 `op` 写入 `item` 的对应方法字段。
fn set_operation(item: &mut PathItem, method: &str, op: utoipa::openapi::path::Operation) {
    match method {
        "GET" => item.get = Some(op),
        "PUT" => item.put = Some(op),
        "POST" => item.post = Some(op),
        "DELETE" => item.delete = Some(op),
        "PATCH" => item.patch = Some(op),
        "OPTIONS" => item.options = Some(op),
        "HEAD" => item.head = Some(op),
        _ => item.trace = Some(op),
    }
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

/// 按装配配置生成 OpenAPI（全量与子集共用入口）。
///
/// 与 [`build_openapi`] 的差别只是「从哪来 Namespace 清单」——装配参数化后，
/// 在线 Swagger 与离线 `gen-doc` 走同一份过滤逻辑，避免「文档说的」与「实际挂的」漂移。
pub fn build_openapi_for(assembly: &RouterAssembly) -> utoipa::openapi::OpenApi {
    build_openapi(&select_namespaces(assembly))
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
