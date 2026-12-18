//! 外部身份与影子账号集成测试（ADR-058，plan 057-058 步骤 02）。
//!
//! 覆盖两类验证：
//! - **开户幂等与隔离**：直调 `identity::resolve_or_create`，核对 `sys_users` /
//!   `ext_user_identities` 的行数变化与身份取值（含 `auto_provision` 关闭分支）。
//! - **通道行为**：走真实 HTTP router（`/auth/login` + `/user/list` + `/user/{id}`），
//!   验证影子账号不可登录（401 而非 500）与管理端列表恒定隐藏外部身份。
//! - **管理面写路径守卫**：影子身份的 `PUT` / `DELETE /user/{id}` 一律 404（ADR-058 决策 3），
//!   且平台身份的同两条写路径不受影响。
//!
//! 需活体 PostgreSQL + Redis（`#[ignore]`，沿用 conversation_scope_alignment 模式）：
//! ```bash
//! cargo test --lib -- integration::external_identity --ignored --nocapture --test-threads=1
//! ```
//!
//! **`--test-threads=1` 是必需，不是性能取舍**：全部用例共用同一组
//! `(TENANT_EXT, APP_ID, EXT_ID)` 常量，`cleanup_identity` 会按该三元组物理删除映射行
//! 与影子行；并行跑时后启动的用例会清掉前一个用例正在用的行，产生随机假失败。
//! 只挂 `auth` + `user` 两个 namespace + `jwt_auth`，**不接 `role_auth`**——本用例验证的是
//! 身份模型与 handler 级过滤，不是路径级角色拦截。

// selfcheck:ignore-coverage — 集成测试需活体 PG + Redis，#[ignore] 默认跳过

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use sea_orm::{ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};
use tower::ServiceExt;

use crate::gateway::AppState;
use crate::gateway::error::ApiError;
use crate::gateway::handler::business::{auth as auth_ns, user as user_ns};
use crate::gateway::identity::{resolve_or_create, shadow_username};
use crate::gateway::middleware::jwt::issue_token;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::models::base;
use crate::shared::models::system::ext_user_identity::{self, Entity as ExtEntity};
use crate::shared::models::system::user::{self, Entity as UserEntity};
use crate::shared::schema::system::{UserKind, UserRole};

/// 测试租户（测试库无外键约束，无需预置 `sys_tenants` 行）。
const TENANT_EXT: i64 = 9201;
const TENANT_EXT_B: i64 = 9202;
/// 管理端操作者（租户管理员，非外部身份）。
const USER_ADMIN: i64 = 9210;

/// 两个应用标识——同一外部标识在不同应用下应建成不同影子账号。
const APP_ID: &str = "app_0000000000000001";
const APP_ID_B: &str = "app_0000000000000002";
/// 外部平台声明的用户标识。
const EXT_ID: &str = "ext-user-001";

/// 从 `src/shared/config/config.toml` 加载完整配置。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

/// 连接测试 DB（从 config.toml 读取）。
async fn test_db(cfg: &AppConfig) -> DatabaseConnection {
    connector::connect(&cfg.database).await.expect("连接 DB 失败")
}

/// 构造 gateway AppState（真实 DB + Redis 池）。
async fn make_state(cfg: &AppConfig) -> AppState {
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
        external_auto_provision: false,
        kb_default_dim: 1024,
        kb_cfg: None,
    }
}

/// 挂载 auth + user 两个 namespace 的最小 Router（不接 role_auth）。
fn build_app(state: AppState) -> Router {
    Router::new()
        .merge(auth_ns::group().initialize(Router::new()))
        .merge(user_ns::group().initialize(Router::new()))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::gateway::middleware::jwt::jwt_auth,
        ))
        .with_state(state)
}

/// 测试夹具：最小 Router + DB 句柄 + 管理端 token。
struct Fixture {
    app: Router,
    db: DatabaseConnection,
    /// 租户 `TENANT_EXT` 的租户管理员 token
    admin: String,
}

async fn setup(cfg: &AppConfig) -> Fixture {
    base::init_snowflake(1, 1);
    let db = test_db(cfg).await;
    let state = make_state(cfg).await;
    let admin = issue_token(&state, USER_ADMIN, TENANT_EXT, "ext-admin", UserRole::TenantAdmin)
        .expect("签发管理端 token 失败");
    let app = build_app(state);
    Fixture { db, app, admin }
}

// ── 直查辅助 ──

/// 统计某外部标识的未软删映射行数。
async fn count_mappings(
    db: &DatabaseConnection,
    tenant_id: i64,
    app_id: &str,
    ext_id: &str,
) -> usize {
    ExtEntity::find()
        .filter(ext_user_identity::Column::TenantId.eq(tenant_id))
        .filter(ext_user_identity::Column::AppId.eq(app_id))
        .filter(ext_user_identity::Column::ExternalUserId.eq(ext_id))
        .filter(ext_user_identity::Column::DeletedAt.is_null())
        .all(db)
        .await
        .expect("查询映射失败")
        .len()
}

/// 统计某租户下某 `kind` 的用户行数（不含软删）。
async fn count_users_of_kind(db: &DatabaseConnection, tenant_id: i64, kind: UserKind) -> usize {
    UserEntity::find()
        .filter(user::Column::TenantId.eq(tenant_id))
        .filter(user::Column::Kind.eq(kind.to_db_str()))
        .filter(user::Column::DeletedAt.is_null())
        .all(db)
        .await
        .expect("查询用户失败")
        .len()
}

/// 物理清理某外部标识的映射行与影子账号（含孤儿行），保证用例可重复运行。
async fn cleanup_identity(db: &DatabaseConnection, tenant_id: i64, app_id: &str, ext_id: &str) {
    let mappings = ExtEntity::find()
        .filter(ext_user_identity::Column::TenantId.eq(tenant_id))
        .filter(ext_user_identity::Column::AppId.eq(app_id))
        .filter(ext_user_identity::Column::ExternalUserId.eq(ext_id))
        .all(db)
        .await
        .expect("查询映射失败");
    for m in &mappings {
        let _ = UserEntity::delete_many()
            .filter(user::Column::Id.eq(m.user_id))
            .exec(db)
            .await;
    }
    let _ = ExtEntity::delete_many()
        .filter(ext_user_identity::Column::TenantId.eq(tenant_id))
        .filter(ext_user_identity::Column::AppId.eq(app_id))
        .filter(ext_user_identity::Column::ExternalUserId.eq(ext_id))
        .exec(db)
        .await;
    // 并发用例可能留下无映射引用的孤儿影子行，按用户名兜底清理
    let _ = UserEntity::delete_many()
        .filter(user::Column::Username.eq(shadow_username(tenant_id, app_id, ext_id)))
        .exec(db)
        .await;
}

/// 物理删除一个平台用户。
async fn cleanup_user(db: &DatabaseConnection, user_id: i64) {
    let _ = UserEntity::delete_many()
        .filter(user::Column::Id.eq(user_id))
        .exec(db)
        .await;
}

/// 直接经 ActiveModel 插入一个平台用户（不经 API）。
async fn insert_platform_user(db: &DatabaseConnection, tenant_id: i64, username: &str) -> i64 {
    let active = user::ActiveModel {
        tenant_id: Set(tenant_id),
        username: Set(username.to_string()),
        // 仅为占位：本用例不用它登录，不校验哈希
        password_hash: Set("$argon2id$placeholder".to_string()),
        role: Set(UserRole::User.to_db_str().to_string()),
        kind: Set(UserKind::Platform.to_db_str().to_string()),
        status: Set("active".to_string()),
        ..Default::default()
    };
    active.insert(db).await.expect("插入平台用户失败").id
}

/// 发起一次请求，返回 (状态码, 响应 JSON)。
/// 发起一次带 Bearer token 的请求，返回 `(状态码, 原始文本体)`。
///
/// 需要原始体（而非 JSON 解析结果）时用这个：`ApiError` 的 `IntoResponse` 把 4xx
/// 渲染为 `(StatusCode, String)` → **纯文本体**（`text/plain; charset=utf-8`），不是 JSON。
async fn send_text(
    app: &Router,
    token: &str,
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, String) {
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
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .expect("读取响应体失败");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// 同 [`send_text`]，但把响应体解析为 JSON。
///
/// **注意**：解析失败会 `unwrap_or(Value::Null)`，而 4xx 的响应体是纯文本、必然解析失败，
/// 所以用本函数去断言错误文案只会拿到 `null`。要断言 4xx/5xx 的文案请改用 [`send_text`]。
async fn send(
    app: &Router,
    token: &str,
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let (status, text) = send_text(app, token, method, uri, body).await;
    let json = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    (status, json)
}

// ════════════════════════════════════════════════════════════════
// 开户幂等与隔离
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 首次开户_建一行影子账号与一行映射() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;

    let identity = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, Some("张三"), true)
        .await
        .expect("首次开户应成功");

    assert_eq!(identity.tenant_id, TENANT_EXT);
    assert_eq!(
        identity.username,
        shadow_username(TENANT_EXT, APP_ID, EXT_ID),
        "影子用户名应为三段命名空间"
    );
    assert_eq!(identity.display_name.as_deref(), Some("张三"));
    assert_eq!(count_mappings(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await, 1);

    // 影子行必须是 kind = external + role = user（ADR-058 决策 3）
    let shadow = UserEntity::find_by_id(identity.user_id)
        .one(&fx.db)
        .await
        .expect("查询影子行失败")
        .expect("影子行应存在");
    assert_eq!(shadow.kind, "external");
    assert_eq!(shadow.role, "user");
    assert_eq!(shadow.tenant_id, TENANT_EXT);

    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 重复开户_返回同一身份且不新增行() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;

    let first = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, Some("张三"), true)
        .await
        .expect("首次开户应成功");
    let users_before = count_users_of_kind(&fx.db, TENANT_EXT, UserKind::External).await;

    let second = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, None, true)
        .await
        .expect("重复开户应成功（幂等）");

    assert_eq!(second.user_id, first.user_id, "重复开户必须复用同一影子账号");
    assert_eq!(second.username, first.username);
    assert_eq!(
        count_mappings(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await,
        1,
        "映射行不得因重复调用增长"
    );
    assert_eq!(
        count_users_of_kind(&fx.db, TENANT_EXT, UserKind::External).await,
        users_before,
        "影子行不得因重复调用增长"
    );

    // 入参非空且与库中不同时回填展示名（展示名以 sys_users 影子行为权威）
    let renamed = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, Some("张三丰"), true)
        .await
        .expect("回填展示名应成功");
    assert_eq!(renamed.user_id, first.user_id);
    assert_eq!(renamed.display_name.as_deref(), Some("张三丰"));

    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 不同应用与不同租户_同一外部标识建成不同影子账号() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID_B, EXT_ID).await;
    cleanup_identity(&fx.db, TENANT_EXT_B, APP_ID, EXT_ID).await;

    let base = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, None, true)
        .await
        .expect("开户应成功");
    let other_app = resolve_or_create(&fx.db, TENANT_EXT, APP_ID_B, EXT_ID, None, true)
        .await
        .expect("不同应用开户应成功");
    let other_tenant = resolve_or_create(&fx.db, TENANT_EXT_B, APP_ID, EXT_ID, None, true)
        .await
        .expect("不同租户开户应成功");

    assert_ne!(base.user_id, other_app.user_id, "不同 app_id 应建成不同影子账号");
    assert_ne!(base.user_id, other_tenant.user_id, "不同租户应建成不同影子账号");
    assert_eq!(other_tenant.tenant_id, TENANT_EXT_B);

    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID_B, EXT_ID).await;
    cleanup_identity(&fx.db, TENANT_EXT_B, APP_ID, EXT_ID).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 自动开户关闭_未开户标识拒绝且不落库() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;

    let err = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, None, false)
        .await
        .expect_err("auto_provision 关闭时未开户标识应被拒绝");
    assert!(
        matches!(err, ApiError::Unauthorized(_)),
        "应返回 401（不建号），实际：{err:?}"
    );

    assert_eq!(
        count_mappings(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await,
        0,
        "拒绝路径不得留下映射行"
    );
    assert!(
        UserEntity::find()
            .filter(user::Column::Username.eq(shadow_username(TENANT_EXT, APP_ID, EXT_ID)))
            .one(&fx.db)
            .await
            .expect("查询影子行失败")
            .is_none(),
        "拒绝路径不得留下影子账号"
    );
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 自动开户关闭_已开户标识仍可解析() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;

    let created = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, None, true)
        .await
        .expect("开户应成功");
    let resolved = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, None, false)
        .await
        .expect("已开户标识在开关关闭时仍应可解析");

    assert_eq!(resolved.user_id, created.user_id);

    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;
}

// ════════════════════════════════════════════════════════════════
// 登录链路：影子账号不可登录
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 影子账号登录_401而非500且文案与密码错误一致() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;

    let identity = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, None, true)
        .await
        .expect("开户应成功");

    // 任意密码：必须 401（kind 判定生效），文案与「用户不存在 / 密码错误」完全一致。
    // 用 `send_text` 而非 `send`：401 的体是 `ApiError` 渲染出的**纯文本**，不是 JSON。
    let (status, body) = send_text(
        &fx.app,
        &fx.admin,
        Method::POST,
        "/auth/login",
        Some(serde_json::json!({
            "username": identity.username,
            "password": "whatever-password",
        })),
    )
    .await;
    assert_ne!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "不得因哨兵哈希格式非法而 500"
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED, "影子账号登录应 401：{body}");
    assert_eq!(
        body, "用户名或密码错误",
        "文案必须与密码错误一致，避免身份来源枚举：{body}"
    );

    // 用哨兵值本身当密码：仍须 401——证明 kind 判定发生在 verify_password 之前
    let (status, _) = send(
        &fx.app,
        &fx.admin,
        Method::POST,
        "/auth/login",
        Some(serde_json::json!({
            "username": identity.username,
            "password": "!external-no-login",
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "哨兵值当密码也必须是 401（顺序约束：kind 判定早于密码校验）"
    );

    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;
}

// ════════════════════════════════════════════════════════════════
// 管理端视图：列表隐藏、按 ID 亦不可查（ADR-066 决策 4 取代 ADR-058 决策 10 的按 ID 排查通道）
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 管理端列表_隐藏外部影子身份_按ID亦不可查() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;

    let platform_id = insert_platform_user(&fx.db, TENANT_EXT, "hidden-check-platform").await;
    let shadow = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, None, true)
        .await
        .expect("开户应成功");

    // 列表：恒定过滤 kind = platform（ADR-058 决策 10）
    let (status, json) = send(
        &fx.app,
        &fx.admin,
        Method::GET,
        "/user/list?per_page=200",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "列表应 200：{json}");
    let items = json["items"].as_array().expect("items 应为数组");
    let shadow_id = shadow.user_id.to_string();
    assert!(
        items.iter().all(|it| it["kind"].as_str() == Some("platform")),
        "列表不得含任何外部影子身份：{json}"
    );
    assert!(
        items.iter().all(|it| it["id"].as_str() != Some(shadow_id.as_str())),
        "列表不得含本次开户的影子账号：{json}"
    );
    assert!(
        items
            .iter()
            .any(|it| it["id"].as_str() == Some(platform_id.to_string().as_str())),
        "列表应仍包含平台身份（证明过滤未把整张表滤空）：{json}"
    );

    // Detail：按 ID 亦不可查（ADR-066 决策 4：kind 恒定过滤扩展到全部端点，含 Detail）
    let (status, json) = send(
        &fx.app,
        &fx.admin,
        Method::GET,
        &format!("/user/{}", shadow.user_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "按 ID 查影子行应 404：{json}");

    cleanup_user(&fx.db, platform_id).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;
}

// ════════════════════════════════════════════════════════════════
// 管理面写路径守卫：影子身份不可改 / 不可删（ADR-058 决策 3）
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 管理面写路径_影子身份不可改不可删_平台身份不受影响() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;

    let shadow = resolve_or_create(&fx.db, TENANT_EXT, APP_ID, EXT_ID, None, true)
        .await
        .expect("开户应成功");
    let platform_id = insert_platform_user(&fx.db, TENANT_EXT, "write-guard-platform").await;

    // 影子身份改角色 → 404：不得被提权到管理角色（否则会命中 /media 的管理员豁免，
    // 跨用户读取本租户全部产物——ADR-058 负面后果 1 明示的越权路径）
    let (status, json) = send(
        &fx.app,
        &fx.admin,
        Method::PUT,
        &format!("/user/{}", shadow.user_id),
        Some(serde_json::json!({"role": "tenant_admin"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "改写影子行应 404：{json}");

    // 影子身份删除 → 404：软删会让该外部身份因映射行仍在而永久 500
    let (status, json) = send(
        &fx.app,
        &fx.admin,
        Method::DELETE,
        &format!("/user/{}", shadow.user_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "删除影子行应 404：{json}");

    let after = UserEntity::find_by_id(shadow.user_id)
        .one(&fx.db)
        .await
        .expect("查询影子行失败")
        .expect("影子行应仍存在");
    assert_eq!(after.kind, "external");
    assert_eq!(after.role, "user", "影子行角色不得被改动");
    assert!(after.deleted_at.is_none(), "影子行不得被软删");

    // 反向断言：守卫不得把管理面对平台身份的写路径一起打死。
    // ADR-066 决策 2：TenantAdmin 不可授予管理员角色——role 值被忽略，恒保持 user。
    let (status, json) = send(
        &fx.app,
        &fx.admin,
        Method::PUT,
        &format!("/user/{platform_id}"),
        Some(serde_json::json!({"role": "tenant_admin"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "平台身份应仍可更新：{json}");
    assert_eq!(
        json["role"].as_str(),
        Some("user"),
        "TenantAdmin 的管理员角色授予应被忽略：{json}"
    );

    let (status, json) = send(
        &fx.app,
        &fx.admin,
        Method::DELETE,
        &format!("/user/{platform_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "平台身份应仍可删除：{json}");

    cleanup_user(&fx.db, platform_id).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;
}

// ════════════════════════════════════════════════════════════════
// 管理面租户隔离（ADR-066）：TenantAdmin 仅本租户、仅普通用户；SuperAdmin 全量
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 管理面租户隔离_租户管理员仅本租户普通用户_超管全量() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;

    // 本租户普通用户 + 跨租户用户（TENANT_EXT_B）
    let own_id = insert_platform_user(&fx.db, TENANT_EXT, "scope-own-user").await;
    let foreign_id = insert_platform_user(&fx.db, TENANT_EXT_B, "scope-foreign-user").await;

    // 1) 列表：不得含跨租户用户
    let (status, json) = send(
        &fx.app,
        &fx.admin,
        Method::GET,
        "/user/list?per_page=200",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "列表应 200：{json}");
    let items = json["items"].as_array().expect("items 应为数组");
    let foreign_str = foreign_id.to_string();
    assert!(
        items.iter().all(|it| it["id"].as_str() != Some(foreign_str.as_str())),
        "TenantAdmin 列表不得含跨租户用户：{json}"
    );
    assert!(
        items
            .iter()
            .any(|it| it["id"].as_str() == Some(own_id.to_string().as_str())),
        "TenantAdmin 列表应含本租户普通用户：{json}"
    );

    // 2) 跨租户按 ID 读 / 改 / 删 → 一律 404（不可见 = 不存在，不泄露存在性）
    for (method, label) in [
        (Method::GET, "读"),
        (Method::PUT, "改"),
        (Method::DELETE, "删"),
    ] {
        let body = if method == Method::PUT {
            Some(serde_json::json!({"status": "disabled"}))
        } else {
            None
        };
        let (status, json) = send(
            &fx.app,
            &fx.admin,
            method,
            &format!("/user/{foreign_id}"),
            body,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "跨租户{label}用户应 404：{json}"
        );
    }

    // 3) 本租户普通用户可见可改；但管理员角色授予被忽略（ADR-066 决策 2）
    let (status, json) = send(
        &fx.app,
        &fx.admin,
        Method::PUT,
        &format!("/user/{own_id}"),
        Some(serde_json::json!({"role": "tenant_admin"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "本租户普通用户应可更新：{json}");
    assert_eq!(
        json["role"].as_str(),
        Some("user"),
        "TenantAdmin 不得授予管理员角色：{json}"
    );

    // 4) 创建：管理员角色值被忽略，恒为普通用户（ADR-066 决策 2）
    let (status, json) = send(
        &fx.app,
        &fx.admin,
        Method::POST,
        "/user/create",
        Some(serde_json::json!({
            "username": "scope-create-user",
            "password": "Str0ng!Pass",
            "role": "super_admin",
            "status": "active"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "创建应 200：{json}");
    assert_eq!(
        json["role"].as_str(),
        Some("user"),
        "TenantAdmin 创建的用户不得为管理员角色：{json}"
    );
    let created_id: i64 = json["id"]
        .as_str()
        .expect("id 应为雪花字符串")
        .parse()
        .expect("id 解析失败");
    cleanup_user(&fx.db, created_id).await;

    // 5) SuperAdmin 跨租户全量：列表含跨租户用户，按 ID 可改、可授予管理员角色
    let state = make_state(&cfg).await;
    let super_token = issue_token(&state, 9299, TENANT_EXT, "ext-super", UserRole::SuperAdmin)
        .expect("签发超管 token 失败");
    let super_app = build_app(state);

    let (status, json) = send(
        &super_app,
        &super_token,
        Method::GET,
        "/user/list?per_page=200",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "超管列表应 200：{json}");
    let items = json["items"].as_array().expect("items 应为数组");
    let foreign_str = foreign_id.to_string();
    assert!(
        items
            .iter()
            .any(|it| it["id"].as_str() == Some(foreign_str.as_str())),
        "SuperAdmin 列表应含跨租户用户：{json}"
    );

    let (status, json) = send(
        &super_app,
        &super_token,
        Method::PUT,
        &format!("/user/{own_id}"),
        Some(serde_json::json!({"role": "tenant_admin"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "超管应可授予管理员角色：{json}");
    assert_eq!(json["role"].as_str(), Some("tenant_admin"));

    cleanup_user(&fx.db, own_id).await;
    cleanup_user(&fx.db, foreign_id).await;
    cleanup_identity(&fx.db, TENANT_EXT, APP_ID, EXT_ID).await;
}
