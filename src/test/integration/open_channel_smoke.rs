//! 开放通道端到端冒烟（ADR-057，plan 057-058 步骤 05 / 06 / 07）。
//!
//! 需活体 PostgreSQL + Redis（`#[ignore]`，沿用 external_identity 模式）：
//! ```bash
//! cargo test --lib -- integration::open_channel_smoke --ignored --nocapture --test-threads=1
//! ```
//!
//! **`--test-threads=1` 是必需，不是性能取舍**：本夹具的 `setup()` 会物理清空
//! `TENANT` / `TENANT_B` 两个租户的全部相关行，以保证用例可重复运行。`cargo test`
//! 默认多线程并行，会让两个用例互相删掉对方刚建的数据，表现为随机的「列表为空」
//! 「key 刚签发就 401」「复用 `app_id` 却报 422」等**假失败**。串行跑是本夹具设计的前提。
//!
//! 同时挂两个 Router，覆盖两条通道：
//! - **管理面**（`jwt_auth` + `role_auth` + `/app-key`）：签发 / 列表 / 禁用 key
//! - **开放面**（`build_open_router`）：`tenant_key_auth` + `/open/v1` 开放子集
//!
//! 覆盖点（对应各步验收清单）：
//! - 开放子集的路由边界分两种（**不可混称「都不存在」**，见 `开写路径未挂载…` 用例）：
//!   - **路径整体不存在 → 404**：swagger（`/open/v1/swagger-ui`、`/api-docs`）、管理面（`/user` `/llm` …）
//!   - **路径存在、方法未注册 → 405 + `Allow`**：`/conversation/{id}` 的 `PUT` / `DELETE`
//!     （该路径的 `GET` 详情是开放端点，故路径在路由表里是存在的）
//! - 无 key / key 不存在 / 禁用 / 过期 / secret 错 → 状态码与响应体**全部一致**
//! - 合法 key → 建会话 → `conversation.user_id` = 影子行 id（ADR-059 作用域自然生效）
//! - 跨外部标识隔离：读他人会话 → 404
//! - 禁用 key 后立即 401（决策 14 的止损路径）
//! - `/app-key` 的两层权限（路径层 ADMIN_PATHS + handler 层租户判定）
//! - `app_id` 复用（轮换）与「造新 app_id」被拒
//! - `AppState.jwt_secret == None` 时 `jwt_auth` fail-closed（401 而非 500）

// selfcheck:ignore-coverage — 集成测试需活体 PG + Redis，#[ignore] 默认跳过

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};
use tower::ServiceExt;

use crate::gateway::AppState;
use crate::gateway::handler::business::app_key as app_key_ns;
use crate::gateway::identity::shadow_username;
use crate::gateway::key;
use crate::gateway::middleware::auth::role_auth;
use crate::gateway::middleware::jwt::{issue_token, jwt_auth};
use crate::gateway::router::{RouterAssembly, build_open_router, build_router_with};
use crate::shared::config::loader::AppConfig;
use crate::shared::db::{connector, operator};
use crate::shared::models::base;
use crate::shared::models::chat::conversation;
use crate::shared::models::system::ext_user_identity;
use crate::shared::models::system::tenant_key;
use crate::shared::models::system::user;
use crate::shared::schema::system::{KeyStatus, UserRole};

/// 测试租户（测试库无外键约束，无需预置 `sys_tenants` 行）。
const TENANT: i64 = 9301;
const TENANT_B: i64 = 9302;
/// 管理面操作者。
const USER_ADMIN: i64 = 9310;
/// 外部平台声明的两个用户标识（须为可见 ASCII，见 `normalize_external_user_id`）。
const EXT_ALICE: &str = "alice-smoke";
const EXT_BOB: &str = "bob-smoke";

fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

async fn test_db(cfg: &AppConfig) -> DatabaseConnection {
    connector::connect(&cfg.database).await.expect("连接 DB 失败")
}

/// 构造 AppState（`external_auto_provision` 由参数决定，其余取配置值）。
async fn make_state(cfg: &AppConfig, auto_provision: bool) -> AppState {
    let db = test_db(cfg).await;
    let redis_pool =
        crate::shared::redis::connector::create_pool(&cfg.redis).expect("创建 Redis 池失败");
    AppState {
        db,
        jwt_secret: cfg.gateway.jwt_secret.clone(),
        jwt_exp_hours: cfg.gateway.jwt_exp_hours,
        redis_url: cfg.redis.url(),
        redis_pool,
        skills_dir: cfg.agent.skills_dir.clone(),
        skill_import_staging: cfg.agent.skill_import_staging.clone(),
        mcp_secret_key: cfg.agent.mcp_secret_key.clone(),
        tool_timeout_secs: cfg.agent.tool_timeout_secs,
        workspace_root: cfg.agent.workspace.clone(),
        llm_pubkey_pem: cfg.llm.as_ref().and_then(|k| k.public_key_pem.clone()),
        external_auto_provision: auto_provision,
        kb_default_dim: 1024,
        kb_cfg: None,
    }
}

/// 管理面 Router：`jwt_auth` + `role_auth` + `/app-key`（与 `build_router` 的层序一致）。
fn build_mgmt(state: AppState) -> Router {
    app_key_ns::group()
        .initialize(Router::new())
        .layer(axum::middleware::from_fn(role_auth))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            jwt_auth,
        ))
        .with_state(state)
}

struct Fixture {
    /// 开放面（`/open/v1`）
    open: Router,
    /// 管理面（`/app-key`）
    mgmt: Router,
    db: DatabaseConnection,
    /// 租户 `TENANT` 的租户管理员 token
    admin: String,
    /// 平台超管 token（可跨租户签发）
    super_admin: String,
    /// `role = user` 的普通用户 token
    plain_user: String,
}

async fn setup(cfg: &AppConfig) -> Fixture {
    base::init_snowflake(1, 1);
    let db = test_db(cfg).await;
    cleanup(&db).await;

    let state = make_state(cfg, true).await;
    let admin = issue_token(&state, USER_ADMIN, TENANT, "open-admin", UserRole::TenantAdmin)
        .expect("签发管理端 token 失败");
    let super_admin = issue_token(&state, 1, TENANT, "super", UserRole::SuperAdmin)
        .expect("签发超管 token 失败");
    let plain_user = issue_token(&state, USER_ADMIN + 1, TENANT, "plain", UserRole::User)
        .expect("签发普通用户 token 失败");

    Fixture {
        open: build_open_router(state.clone()),
        mgmt: build_mgmt(state),
        db,
        admin,
        super_admin,
        plain_user,
    }
}

/// 物理清理两个测试租户的全部相关行，保证用例可重复运行（含上次失败留下的残骸）。
async fn cleanup(db: &DatabaseConnection) {
    for t in [TENANT, TENANT_B] {
        tenant_key::Entity::delete_many()
            .filter(tenant_key::Column::TenantId.eq(t))
            .exec(db)
            .await
            .expect("清理 sys_tenant_keys 失败");
        conversation::Entity::delete_many()
            .filter(conversation::Column::TenantId.eq(t))
            .exec(db)
            .await
            .expect("清理 chat_conversations 失败");
        ext_user_identity::Entity::delete_many()
            .filter(ext_user_identity::Column::TenantId.eq(t))
            .exec(db)
            .await
            .expect("清理 ext_user_identities 失败");
        user::Entity::delete_many()
            .filter(user::Column::TenantId.eq(t))
            .exec(db)
            .await
            .expect("清理 sys_users 失败");
    }
}

// ── 请求辅助 ──

/// 开放面请求：带（可选的）租户 key 与外部用户标识头；返回 `(状态码, 原始响应体)`。
///
/// 返回原始字节而非 JSON，因为「认证失败的响应体为空」本身是要断言的契约。
async fn send_open(
    app: &Router,
    tenant_key: Option<&str>,
    ext_user: Option<&str>,
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(k) = tenant_key {
        builder = builder.header(key::TENANT_KEY_HEADER, k);
    }
    if let Some(u) = ext_user {
        builder = builder.header(key::EXTERNAL_USER_ID_HEADER, u);
    }
    let payload = match body {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let req = builder.body(payload).expect("构造请求失败");
    let resp = app.clone().oneshot(req).await.expect("请求失败");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 256 * 1024)
        .await
        .expect("读取响应体失败");
    (status, bytes.to_vec())
}

/// 管理面请求（Bearer JWT），返回 `(状态码, 响应 JSON)`。
async fn send_mgmt(
    app: &Router,
    token: &str,
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"));
    let payload = match body {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let req = builder.body(payload).expect("构造请求失败");
    let resp = app.clone().oneshot(req).await.expect("请求失败");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 256 * 1024)
        .await
        .expect("读取响应体失败");
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// 经管理面签发一把 key，返回 `(key_id, secret, app_id)`。
///
/// `<key_id>.<secret>` 即 `X-Tenant-Key` 头的值；`app_id` 用于核对影子用户名。
async fn issue_key(
    mgmt: &Router,
    opener_token: &str,
    body: serde_json::Value,
) -> (String, String, String) {
    let (status, json) = send_mgmt(
        mgmt,
        opener_token,
        Method::POST,
        "/app-key/create",
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "签发 key 应成功：{json}");
    (
        json["key_id"].as_str().expect("响应应有 key_id").to_string(),
        json["secret"].as_str().expect("响应应有 secret").to_string(),
        json["app_id"].as_str().expect("响应应有 app_id").to_string(),
    )
}

/// 直接插库一把 key（用于构造「禁用」「过期」等状态，绕过管理面）。
async fn insert_key(
    db: &DatabaseConnection,
    tenant_id: i64,
    status: KeyStatus,
    expires_at: Option<i64>,
) -> (String, String, String) {
    let g = key::generate().expect("生成 key 失败");
    let active = tenant_key::ActiveModel {
        tenant_id: Set(tenant_id),
        key_id: Set(g.key_id.clone()),
        secret_hash: Set(g.secret_hash.clone()),
        app_id: Set(g.app_id.clone()),
        status: Set(status.to_db_str().to_string()),
        expires_at: Set(expires_at),
        name: Set(Some("smoke".into())),
        ..Default::default()
    };
    operator::insert(db, active).await.expect("插入 key 失败");
    (g.key_id, g.secret, g.app_id)
}

/// 按外部标识查影子行 id。
async fn shadow_user_id(db: &DatabaseConnection, tenant_id: i64, ext_id: &str) -> Option<i64> {
    ext_user_identity::Entity::find()
        .filter(ext_user_identity::Column::TenantId.eq(tenant_id))
        .filter(ext_user_identity::Column::ExternalUserId.eq(ext_id))
        .filter(ext_user_identity::Column::DeletedAt.is_null())
        .one(db)
        .await
        .expect("查询映射失败")
        .map(|m| m.user_id)
}

// ════════════════════════════════════════════════════════════════
// 开放面：认证链路
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 开健康检查_无key可达() {
    let cfg = load_config();
    let fx = setup(&cfg).await;

    let (status, body) = send_open(
        &fx.open,
        None,
        None,
        Method::GET,
        "/open/v1/health",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "健康检查必须在鉴权层之外");
    assert!(
        String::from_utf8_lossy(&body).contains("ok"),
        "响应体应为 {{\"status\":\"ok\"}}"
    );
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 开业务端点_无key为401且响应体为空() {
    let cfg = load_config();
    let fx = setup(&cfg).await;

    let (status, body) = send_open(
        &fx.open,
        None,
        Some(EXT_ALICE),
        Method::GET,
        "/open/v1/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.is_empty(), "认证失败不得返回任何响应体（决策 1）");
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 开认证失败五种情形_状态码与响应体全部一致() {
    // 决策 1 / 设计要点 1：开放面在公网，「key 不存在」「已禁用」「已过期」「secret 错误」
    // MUST NOT 可区分——否则攻击者能把「猜 key_id」变成可枚举
    let cfg = load_config();
    let fx = setup(&cfg).await;

    let (live_id, live_secret, _) = insert_key(&fx.db, TENANT, KeyStatus::Active, None).await;
    let (disabled_id, disabled_secret, _) =
        insert_key(&fx.db, TENANT, KeyStatus::Disabled, None).await;
    let (expired_id, expired_secret, _) = insert_key(
        &fx.db,
        TENANT,
        KeyStatus::Active,
        Some(base::now_millis() - 1_000),
    )
    .await;

    let cases: Vec<(&str, String)> = vec![
        ("key_id 不存在", "fk_0000000000000000.deadbeef".to_string()),
        ("已禁用", format!("{disabled_id}.{disabled_secret}")),
        ("已过期", format!("{expired_id}.{expired_secret}")),
        ("secret 错误", format!("{live_id}.{}", "0".repeat(64))),
        (
            "secret 为空",
            format!("{live_id}."),
        ),
        ("无分隔符", live_id.clone()),
        ("三段", format!("{live_id}.{live_secret}.extra")),
        ("头为空", String::new()),
    ];

    for (name, header) in cases {
        let (status, body) = send_open(
            &fx.open,
            Some(&header),
            Some(EXT_ALICE),
            Method::GET,
            "/open/v1/conversation/list",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{name} 应为 401");
        assert!(body.is_empty(), "{name} 的响应体必须为空");
    }

    // 正向对照：合法 key 放行（证明上面的 401 不是「全路径都 401」）
    let (status, _) = send_open(
        &fx.open,
        Some(&format!("{live_id}.{live_secret}")),
        Some(EXT_ALICE),
        Method::GET,
        "/open/v1/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "合法 key 应放行");
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 开外部标识缺失或非法_401且不建号() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let (key_id, secret, _) = insert_key(&fx.db, TENANT, KeyStatus::Active, None).await;
    let header = format!("{key_id}.{secret}");

    for (name, ext) in [
        ("缺失", None),
        ("空串", Some("")),
        // 分隔符为 `__`（ADR-058 决策 8）：`a__b` 会破坏三段结构故非法；`a.b` 反而合法（见下方正向对照）
        ("含分段符", Some("a__b")),
        ("仅空白", Some("   ")),
    ] {
        let (status, _) = send_open(
            &fx.open,
            Some(&header),
            ext,
            Method::GET,
            "/open/v1/conversation/list",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{name} 应为 401");
    }

    assert_eq!(
        shadow_user_id(&fx.db, TENANT, "a__b").await,
        None,
        "非法标识不得建号"
    );

    // 正向对照：`.` 不再是禁用字符（改分隔符为 `__` 的目的），含点标识应正常放行并开户
    let (status, _) = send_open(
        &fx.open,
        Some(&header),
        Some("a.b"),
        Method::GET,
        "/open/v1/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "含 `.` 的外部标识应放行");
    assert!(
        shadow_user_id(&fx.db, TENANT, "a.b").await.is_some(),
        "含 `.` 的标识应被接受并开户"
    );
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 开自动开户关闭_未开户标识401且不建行() {
    // ADR-058 决策 7 的应用级开关（`[open] external-auto-provision`）
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let (key_id, secret, _) = insert_key(&fx.db, TENANT, KeyStatus::Active, None).await;

    let state = make_state(&cfg, false).await;
    let closed = build_open_router(state);

    let (status, body) = send_open(
        &closed,
        Some(&format!("{key_id}.{secret}")),
        Some(EXT_ALICE),
        Method::GET,
        "/open/v1/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.is_empty());
    assert_eq!(
        shadow_user_id(&fx.db, TENANT, EXT_ALICE).await,
        None,
        "开户关闭时 MUST NOT 建任何行"
    );

    // 兜底对照：同一把 key 在开户开启的进程里可用
    let (status, _) = send_open(
        &fx.open,
        Some(&format!("{key_id}.{secret}")),
        Some(EXT_ALICE),
        Method::GET,
        "/open/v1/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

// ════════════════════════════════════════════════════════════════
// 开放面：开放子集路由边界
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 开写路径未挂载_put与delete返回405且allow不含写方法() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let (key_id, secret, _) = insert_key(&fx.db, TENANT, KeyStatus::Active, None).await;

    for method in [Method::PUT, Method::DELETE] {
        // 这里不用 `send_open`：本用例要断言响应头（`Allow`），必须拿到完整 `Response`。
        let req = Request::builder()
            .method(method.clone())
            .uri("/open/v1/conversation/1234567890")
            .header(key::TENANT_KEY_HEADER, format!("{key_id}.{secret}"))
            .header(key::EXTERNAL_USER_ID_HEADER, EXT_ALICE)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::json!({"title": "x"}).to_string()))
            .expect("构造请求失败");
        let resp = fx.open.clone().oneshot(req).await.expect("请求失败");

        // 为什么是 405 而不是 404（决策 10 的准确表述）：
        // `/conversation/{id}` 这个**路径**在开放子集里是存在的（GET 详情在内），
        // 只是 PUT / DELETE 这两个**方法**没被挂上——axum 对「路径命中但方法未注册」
        // 一律回 405 + `Allow` 头。而 `Allow` 头正是「到底挂了哪些方法」的自证，
        // 比 404 更强：404 只说明「这个 URL 不可用」，分不清「路径不存在」与
        // 「路径在、方法被摘掉」，因此写路径消除只能断言到 405 + `Allow`。
        assert_eq!(
            resp.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} 不应挂载（决策 10：写路径靠「不挂载」而非「校验」消除）"
        );
        let allow = resp
            .headers()
            .get(axum::http::header::ALLOW)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(allow.contains("GET"), "{method} 的 Allow 应含 GET：{allow}");
        assert!(
            !allow.contains("PUT"),
            "{method} 的 Allow 不得含 PUT：{allow}"
        );
        assert!(
            !allow.contains("DELETE"),
            "{method} 的 Allow 不得含 DELETE：{allow}"
        );
    }
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 开管理面与swagger在开放进程内不存在() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let (key_id, secret, _) = insert_key(&fx.db, TENANT, KeyStatus::Active, None).await;
    let header = format!("{key_id}.{secret}");

    for uri in [
        "/open/v1/swagger-ui",
        "/open/v1/swagger-ui/",
        "/open/v1/api-docs/openapi.json",
        "/open/v1/user/list",
        "/open/v1/llm/all",
        "/open/v1/app-key/list",
        "/open/v1/tenant/list",
        "/open/v1/skill/list",
        "/open/v1/mcp/all",
        "/open/v1/group/all",
        "/open/v1/chat/health",
    ] {
        let (status, _) = send_open(
            &fx.open,
            Some(&header),
            Some(EXT_ALICE),
            Method::GET,
            uri,
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{uri} 不得存在于开放进程（ADR-057 决策 3 / 6）"
        );
    }
}

// ════════════════════════════════════════════════════════════════
// 开放面：端到端链路与隔离
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 开端到端_签发key建会话_归属为影子账号() {
    let cfg = load_config();
    let fx = setup(&cfg).await;

    // 管理面签发（而非直插库）——把两条通道串起来
    let (key_id, secret, _app_id) = issue_key(
        &fx.mgmt,
        &fx.admin,
        serde_json::json!({"name": "外部平台 A"}),
    )
    .await;
    let header = format!("{key_id}.{secret}");

    let (status, body) = send_open(
        &fx.open,
        Some(&header),
        Some(EXT_ALICE),
        Method::POST,
        "/open/v1/conversation/create",
        Some(serde_json::json!({"title": "来自外部平台"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "建会话应成功");
    let created: serde_json::Value = serde_json::from_slice(&body).expect("解析响应失败");

    let shadow_id = shadow_user_id(&fx.db, TENANT, EXT_ALICE)
        .await
        .expect("应已建影子账号");
    assert_eq!(
        created["user_id"].as_str(),
        Some(shadow_id.to_string().as_str()),
        "conversation.user_id 必须是影子行 id（ADR-058 的落地点）"
    );
    assert_eq!(created["tenant_id"].as_str(), Some(TENANT.to_string().as_str()));

    // 列表只含自己的会话
    let (status, body) = send_open(
        &fx.open,
        Some(&header),
        Some(EXT_ALICE),
        Method::GET,
        "/open/v1/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list: serde_json::Value = serde_json::from_slice(&body).expect("解析响应失败");
    assert_eq!(list["total"].as_i64(), Some(1), "应只看到自己名下的会话：{list}");

    // 详情可读
    let conv_id = created["id"].as_str().expect("响应应有 id");
    let (status, _) = send_open(
        &fx.open,
        Some(&header),
        Some(EXT_ALICE),
        Method::GET,
        &format!("/open/v1/conversation/{conv_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "本人会话详情应可读（决策 10 + ADR-059）");
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 开端到端_跨外部标识读会话返回404() {
    // 隔离由 ADR-059 的 Resource scope（tenant_id + user_id）保证，
    // 开放通道**不新增任何归属判定路径**——本用例正是这个不变量的守门测试
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let (key_id, secret, app_id) = issue_key(&fx.mgmt, &fx.admin, serde_json::json!({})).await;
    let header = format!("{key_id}.{secret}");

    let (status, body) = send_open(
        &fx.open,
        Some(&header),
        Some(EXT_BOB),
        Method::POST,
        "/open/v1/conversation/create",
        Some(serde_json::json!({"title": "bob 的会话"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let bob_conv: serde_json::Value = serde_json::from_slice(&body).expect("解析失败");
    let bob_id = bob_conv["id"].as_str().expect("应有 id").to_string();

    // alice 读 bob 的会话 → 404（不是 403：不泄露资源存在性）
    let (status, _) = send_open(
        &fx.open,
        Some(&header),
        Some(EXT_ALICE),
        Method::GET,
        &format!("/open/v1/conversation/{bob_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "他人会话应是 404");

    // alice 的列表里不含 bob 的会话
    let (status, body) = send_open(
        &fx.open,
        Some(&header),
        Some(EXT_ALICE),
        Method::GET,
        "/open/v1/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list: serde_json::Value = serde_json::from_slice(&body).expect("解析失败");
    assert_eq!(list["total"].as_i64(), Some(0), "不得看到他人会话：{list}");

    // 影子用户名的三段结构（ADR-058 决策 4）：`ext__{tenant_id}__{app_id}__{external_user_id}`。
    // 用 `shadow_username` 直接比对——改名 / 改分段规则会立即失败。
    let shadow = shadow_user_id(&fx.db, TENANT, EXT_BOB)
        .await
        .expect("bob 应有影子行");
    let row = user::Entity::find_by_id(shadow)
        .one(&fx.db)
        .await
        .expect("查询影子行失败")
        .expect("影子行应存在");
    assert_eq!(
        row.username,
        shadow_username(TENANT, &app_id, EXT_BOB),
        "影子用户名应可肉眼解析（三段结构）"
    );
    assert_eq!(row.kind, "external");
    assert_eq!(row.role, "user", "影子账号恒 user（ADR-058 决策 3）");
    assert_eq!(row.tenant_id, TENANT);
}

// ════════════════════════════════════════════════════════════════
// 管理面：/app-key 的两层权限与 key 生命周期
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 应用key_普通用户在路径层被挡为403() {
    // 决策 13：漏登记 ADMIN_PATHS 的后果是「任何登录用户都能给自己签发 key」
    let cfg = load_config();
    let fx = setup(&cfg).await;

    for (method, uri, body) in [
        (Method::POST, "/app-key/create", Some(serde_json::json!({}))),
        (Method::GET, "/app-key/list", None),
        (Method::PUT, "/app-key/1/disable", None),
        (Method::PUT, "/app-key/1/enable", None),
    ] {
        let (status, _) = send_mgmt(&fx.mgmt, &fx.plain_user, method.clone(), uri, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri} 应 403");
    }
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 应用key_租户管理员只能为本租户签发() {
    let cfg = load_config();
    let fx = setup(&cfg).await;

    // 不传 tenant_id → 归属自身租户
    let (status, json) = send_mgmt(
        &fx.mgmt,
        &fx.admin,
        Method::POST,
        "/app-key/create",
        Some(serde_json::json!({"name": "自助签发"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["tenant_id"].as_str(), Some(TENANT.to_string().as_str()));
    assert_eq!(json["status"].as_str(), Some("active"));

    // 显式指定他人租户 → 403（决策 13 越权 MUST 被拒绝）
    let (status, _) = send_mgmt(
        &fx.mgmt,
        &fx.admin,
        Method::POST,
        "/app-key/create",
        Some(serde_json::json!({"tenant_id": TENANT_B})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 超管可为任意租户签发
    let (status, json) = send_mgmt(
        &fx.mgmt,
        &fx.super_admin,
        Method::POST,
        "/app-key/create",
        Some(serde_json::json!({"tenant_id": TENANT_B})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["tenant_id"].as_str(), Some(TENANT_B.to_string().as_str()));
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 应用key_列表不含secret_且租户管理员只见本租户() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    issue_key(&fx.mgmt, &fx.admin, serde_json::json!({})).await;
    issue_key(
        &fx.mgmt,
        &fx.super_admin,
        serde_json::json!({"tenant_id": TENANT_B}),
    )
    .await;

    let (status, json) = send_mgmt(&fx.mgmt, &fx.admin, Method::GET, "/app-key/list", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = json["items"].as_array().expect("应有 items");
    assert_eq!(items.len(), 1, "租户管理员只见本租户：{json}");
    assert!(
        !json.to_string().contains("\"secret\""),
        "列表响应不得含 secret：{json}"
    );
    assert!(
        !json.to_string().contains("secret_hash"),
        "列表响应不得含 secret_hash：{json}"
    );

    let (status, json) = send_mgmt(
        &fx.mgmt,
        &fx.super_admin,
        Method::GET,
        "/app-key/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json["items"].as_array().map(Vec::len),
        Some(2),
        "超管不加租户过滤：{json}"
    );
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 应用key_禁用后该key立即401() {
    // 决策 14：禁用是唯一的下线手段（泄露 / 废弃即时止损）
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let (key_id, secret, _) = issue_key(&fx.mgmt, &fx.admin, serde_json::json!({})).await;
    let header = format!("{key_id}.{secret}");

    let (status, _) = send_open(
        &fx.open,
        Some(&header),
        Some(EXT_ALICE),
        Method::GET,
        "/open/v1/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "禁用前应可用");

    // 取 id 后禁用
    let (_, json) = send_mgmt(&fx.mgmt, &fx.admin, Method::GET, "/app-key/list", None).await;
    let id = json["items"][0]["id"]
        .as_str()
        .expect("列表应有 id")
        .to_string();
    let (status, json) = send_mgmt(
        &fx.mgmt,
        &fx.admin,
        Method::PUT,
        &format!("/app-key/{id}/disable"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["status"].as_str(), Some("disabled"));

    let (status, body) = send_open(
        &fx.open,
        Some(&header),
        Some(EXT_ALICE),
        Method::GET,
        "/open/v1/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "禁用后应立即失效");
    assert!(body.is_empty());

    // 再启用后恢复可用（决策 2：可独立启用）
    let (status, _) = send_mgmt(
        &fx.mgmt,
        &fx.admin,
        Method::PUT,
        &format!("/app-key/{id}/enable"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send_open(
        &fx.open,
        Some(&header),
        Some(EXT_ALICE),
        Method::GET,
        "/open/v1/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "重新启用后应恢复");
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 应用key_跨租户操作他人key为404() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    // 超管为 TENANT_B 签一把，再由 TENANT 的管理员尝试禁用
    issue_key(
        &fx.mgmt,
        &fx.super_admin,
        serde_json::json!({"tenant_id": TENANT_B}),
    )
    .await;
    let (_, json) = send_mgmt(&fx.mgmt, &fx.super_admin, Method::GET, "/app-key/list", None).await;
    let id = json["items"][0]["id"]
        .as_str()
        .expect("应有 id")
        .to_string();

    let (status, _) = send_mgmt(
        &fx.mgmt,
        &fx.admin,
        Method::PUT,
        &format!("/app-key/{id}/disable"),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "越权与不存在同码 404（不泄露该 key 属于其他租户）"
    );
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 应用key_app_id复用用于轮换_造新值被拒() {
    let cfg = load_config();
    let fx = setup(&cfg).await;

    // 首次签发：未传 app_id → 服务端生成
    let (key_id_1, secret_1, app_id) =
        issue_key(&fx.mgmt, &fx.admin, serde_json::json!({"name": "第一把"})).await;

    // 轮换：复用同一 app_id → 200，且新 key 的 app_id 一致
    // （决策 16 的必然推论：换 app_id 会让外部用户的影子身份重新开户 = 丢失全部历史）
    let (key_id_2, secret_2, app_id_2) = issue_key(
        &fx.mgmt,
        &fx.admin,
        serde_json::json!({"app_id": app_id, "name": "轮换"}),
    )
    .await;
    assert_eq!(app_id_2, app_id, "轮换必须复用 app_id");
    assert_ne!(key_id_2, key_id_1, "轮换应产出新的 key_id");

    // 新旧两把并存且都可用——这正是轮换期的正常状态（决策 2：可多把并存）
    for (label, id, secret) in [("旧", &key_id_1, &secret_1), ("新", &key_id_2, &secret_2)] {
        let (status, _) = send_open(
            &fx.open,
            Some(&format!("{id}.{secret}")),
            Some(EXT_ALICE),
            Method::GET,
            "/open/v1/conversation/list",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{label} key 在轮换期应可用");
    }

    // 从未使用过的 app_id → 422（排除「造新值」，即决策 16 禁止的自报）
    let (status, _) = send_mgmt(
        &fx.mgmt,
        &fx.admin,
        Method::POST,
        "/app-key/create",
        Some(serde_json::json!({"app_id": "app_ffffffffffffffff"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // 同租户同 app_id 未被唯一约束阻挡（轮换的前提）
    let (_, json) = send_mgmt(&fx.mgmt, &fx.admin, Method::GET, "/app-key/list", None).await;
    assert_eq!(
        json["items"].as_array().map(Vec::len),
        Some(2),
        "同 app_id 下应并存两把 key：{json}"
    );
}

// ════════════════════════════════════════════════════════════════
// 决策 6 的兜底：无密钥进程挂上 jwt_auth 也只能全拒
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn jwt认证_无密钥时fail_closed_401而非500() {
    let cfg = load_config();
    let mut state = make_state(&cfg, false).await;
    state.jwt_secret = None; // 模拟 open 进程被误挂全量装配的情形

    let app = build_router_with(state, RouterAssembly::full());

    let req = Request::builder()
        .method(Method::GET)
        .uri("/user/list")
        .header("authorization", "Bearer whatever")
        .body(Body::empty())
        .expect("构造请求失败");
    let resp = app.clone().oneshot(req).await.expect("请求失败");
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "无密钥应一律 401（不用空密钥验签，也不报 500 误导排查方向）"
    );

    // 白名单路径仍放行（证明不是「所有请求都 401」）
    let req = Request::builder()
        .method(Method::GET)
        .uri("/auth/login")
        .body(Body::empty())
        .expect("构造请求失败");
    let resp = app.oneshot(req).await.expect("请求失败");
    assert_ne!(resp.status(), StatusCode::UNAUTHORIZED, "公开路径不应被拒");
}
