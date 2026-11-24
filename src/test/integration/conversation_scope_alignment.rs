//! conversation 资源作用域对齐集成测试（ADR-059 / plan 59 步骤 05）。
//!
//! 走真实 HTTP router + JWT 认证，验证 `GET` / `PUT` / `DELETE /conversation/{id}`
//! 与 `GET /conversation/list` 共用同一份归属作用域：列表不可见 ⇒ 按 ID 也不可见（404），
//! 且不因角色豁免、不以 403 区分「不存在」与「无权」。
//!
//! 需活体 PostgreSQL + Redis（`#[ignore]`，沿用 conversation_create_agent_binding 模式）：
//! ```bash
//! cargo test --lib -- integration::conversation_scope_alignment --ignored --nocapture
//! ```
//! 只挂 `conversation::group()` + `jwt_auth`，**不接 `role_auth`**——本用例验证的是归属校验
//! 本身，不是路径级角色拦截。

// selfcheck:ignore-coverage — 集成测试需活体 PG + Redis，#[ignore] 默认跳过

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use sea_orm::{ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};
use tower::ServiceExt;

use crate::gateway::handler::business::conversation as conversation_ns;
use crate::gateway::middleware::jwt::issue_token;
use crate::gateway::AppState;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::models::base;
use crate::shared::models::chat::conversation::{self, Entity as ConversationEntity};
use crate::shared::schema::system::UserRole;

/// 测试租户 / 用户（测试库无外键约束，无需预置 sys_tenants / sys_users 行）。
const TENANT_A: i64 = 9001;
const TENANT_B: i64 = 9002;
const USER_ME: i64 = 9101;
const USER_OTHER: i64 = 9102;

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

/// 仅挂载 conversation namespace + jwt_auth 的最小 Router（不接 role_auth，聚焦归属校验）。
fn build_app(state: AppState) -> Router {
    Router::new()
        .merge(conversation_ns::group().initialize(Router::new()))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::gateway::middleware::jwt::jwt_auth,
        ))
        .with_state(state)
}

/// 测试夹具：最小 Router + DB 句柄 + 各身份 token。
struct Fixture {
    app: Router,
    db: DatabaseConnection,
    /// 租户 A / 本人 / 普通用户
    me: String,
    /// 租户 A / 本人 / 租户管理员——用于验证「不因角色豁免」
    tenant_admin: String,
    /// 租户 A / 本人 / 超级管理员——同上
    super_admin: String,
    /// 租户 B / 本人——用于跨租户用例
    other_tenant: String,
}

async fn setup(cfg: &AppConfig) -> Fixture {
    base::init_snowflake(1, 1);
    let db = test_db(cfg).await;
    let state = make_state(cfg).await;
    let me = issue_token(&state, USER_ME, TENANT_A, "me", UserRole::User).unwrap();
    let tenant_admin =
        issue_token(&state, USER_ME, TENANT_A, "me", UserRole::TenantAdmin).unwrap();
    let super_admin =
        issue_token(&state, USER_ME, TENANT_A, "me", UserRole::SuperAdmin).unwrap();
    let other_tenant = issue_token(&state, USER_ME, TENANT_B, "me", UserRole::User).unwrap();
    let app = build_app(state);
    Fixture {
        app,
        db,
        me,
        tenant_admin,
        super_admin,
        other_tenant,
    }
}

/// 直接经 ActiveModel 插入会话（不走 API，避免用被测端点构造前置条件）。
async fn insert_conversation(
    db: &DatabaseConnection,
    tenant_id: i64,
    user_id: i64,
    title: &str,
) -> i64 {
    let active = conversation::ActiveModel {
        tenant_id: Set(tenant_id),
        user_id: Set(user_id),
        title: Set(title.to_string()),
        ..Default::default()
    };
    active.insert(db).await.expect("插入会话失败").id
}

/// 读取会话（不过滤 deleted_at，便于断言软删副作用）。
async fn fetch_conversation(db: &DatabaseConnection, id: i64) -> conversation::Model {
    ConversationEntity::find_by_id(id)
        .one(db)
        .await
        .expect("查询会话失败")
        .expect("会话应存在")
}

/// 物理删除测试数据。
async fn cleanup_conversation(db: &DatabaseConnection, id: i64) {
    let _ = ConversationEntity::delete_many()
        .filter(conversation::Column::Id.eq(id))
        .exec(db)
        .await;
}

/// 发起一次请求，返回 (状态码, 响应 JSON)。
async fn send(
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
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .expect("读取响应体失败");
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 本人会话_详情更新删除均成功() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let id = insert_conversation(&fx.db, TENANT_A, USER_ME, "本人会话").await;

    let uri = format!("/conversation/{id}");

    let (status, json) = send(&fx.app, &fx.me, Method::GET, &uri, None).await;
    assert_eq!(status, StatusCode::OK, "本人会话详情应 200：{json}");

    let (status, json) = send(
        &fx.app,
        &fx.me,
        Method::PUT,
        &uri,
        Some(serde_json::json!({"title": "已更新标题"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "本人会话更新应 200：{json}");
    assert_eq!(
        fetch_conversation(&fx.db, id).await.title,
        "已更新标题",
        "更新应真正落库"
    );

    let (status, json) = send(&fx.app, &fx.me, Method::DELETE, &uri, None).await;
    assert_eq!(status, StatusCode::OK, "本人会话删除应 200：{json}");
    assert!(
        fetch_conversation(&fx.db, id).await.deleted_at.is_some(),
        "删除应写入 deleted_at（软删）"
    );

    cleanup_conversation(&fx.db, id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 同租户他人会话_详情404而非403且不复述内容() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let id = insert_conversation(&fx.db, TENANT_A, USER_OTHER, "他人会话机密标题").await;

    let (status, json) = send(
        &fx.app,
        &fx.me,
        Method::GET,
        &format!("/conversation/{id}"),
        None,
    )
    .await;
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "越权必须 404，不得用 403 区分「不存在」与「无权」（ADR-059 决策 2）"
    );
    assert_eq!(status, StatusCode::NOT_FOUND, "同租户他人会话详情应 404：{json}");
    assert!(
        !json.to_string().contains("他人会话机密标题"),
        "404 响应不得泄露会话任何字段：{json}"
    );

    cleanup_conversation(&fx.db, id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 同租户他人会话_更新404且数据未被篡改() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let id = insert_conversation(&fx.db, TENANT_A, USER_OTHER, "他人会话原标题").await;

    let (status, json) = send(
        &fx.app,
        &fx.me,
        Method::PUT,
        &format!("/conversation/{id}"),
        Some(serde_json::json!({"title": "被越权篡改"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "越权更新应 404：{json}");
    assert_eq!(
        fetch_conversation(&fx.db, id).await.title,
        "他人会话原标题",
        "404 之外必须确认数据未被改动（写路径不可逆，ADR-059 决策 5）"
    );

    cleanup_conversation(&fx.db, id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 同租户他人会话_删除404且未被软删() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let id = insert_conversation(&fx.db, TENANT_A, USER_OTHER, "他人会话勿删").await;

    let (status, json) = send(
        &fx.app,
        &fx.me,
        Method::DELETE,
        &format!("/conversation/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "越权删除应 404：{json}");
    assert!(
        fetch_conversation(&fx.db, id).await.deleted_at.is_none(),
        "404 之外必须确认 deleted_at 仍为 NULL（删除不可逆，ADR-059 决策 5）"
    );

    cleanup_conversation(&fx.db, id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 跨租户会话_三方法均404且无副作用() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let id = insert_conversation(&fx.db, TENANT_A, USER_OTHER, "跨租户会话").await;
    let uri = format!("/conversation/{id}");

    let (get_status, _) = send(&fx.app, &fx.other_tenant, Method::GET, &uri, None).await;
    let (put_status, _) = send(
        &fx.app,
        &fx.other_tenant,
        Method::PUT,
        &uri,
        Some(serde_json::json!({"title": "跨租户篡改"})),
    )
    .await;
    let (del_status, _) = send(&fx.app, &fx.other_tenant, Method::DELETE, &uri, None).await;

    assert_eq!(get_status, StatusCode::NOT_FOUND, "跨租户详情应 404");
    assert_eq!(put_status, StatusCode::NOT_FOUND, "跨租户更新应 404");
    assert_eq!(del_status, StatusCode::NOT_FOUND, "跨租户删除应 404");

    let persisted = fetch_conversation(&fx.db, id).await;
    assert_eq!(persisted.title, "跨租户会话", "跨租户更新不得改动数据");
    assert!(persisted.deleted_at.is_none(), "跨租户删除不得改动数据");

    cleanup_conversation(&fx.db, id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 管理员角色_同租户他人会话同样404() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let id = insert_conversation(&fx.db, TENANT_A, USER_OTHER, "管理员也读不到的会话").await;
    let uri = format!("/conversation/{id}");

    // 租户管理员：三方法均 404（与 List 的 scope 无条件强制一致，ADR-059 决策 3）
    let (get_status, _) = send(&fx.app, &fx.tenant_admin, Method::GET, &uri, None).await;
    let (put_status, _) = send(
        &fx.app,
        &fx.tenant_admin,
        Method::PUT,
        &uri,
        Some(serde_json::json!({"title": "管理员篡改"})),
    )
    .await;
    let (del_status, _) = send(&fx.app, &fx.tenant_admin, Method::DELETE, &uri, None).await;
    assert_eq!(get_status, StatusCode::NOT_FOUND, "tenant_admin 详情应 404（不豁免）");
    assert_eq!(put_status, StatusCode::NOT_FOUND, "tenant_admin 更新应 404（不豁免）");
    assert_eq!(del_status, StatusCode::NOT_FOUND, "tenant_admin 删除应 404（不豁免）");

    // 超级管理员：同样 404（与 /media 的同租户管理员豁免 ADR-028 形成对照）
    let (sa_status, _) = send(&fx.app, &fx.super_admin, Method::GET, &uri, None).await;
    assert_eq!(sa_status, StatusCode::NOT_FOUND, "super_admin 详情应 404（不豁免）");

    let persisted = fetch_conversation(&fx.db, id).await;
    assert_eq!(persisted.title, "管理员也读不到的会话", "管理员越权更新不得改动数据");
    assert!(persisted.deleted_at.is_none(), "管理员越权删除不得改动数据");

    cleanup_conversation(&fx.db, id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 不存在的会话_与越权同码404() {
    let cfg = load_config();
    let fx = setup(&cfg).await;

    // 用一个超大雪花 id，保证不存在
    let missing_id = 799999999999999998_i64;
    let (status, json) = send(
        &fx.app,
        &fx.me,
        Method::GET,
        &format!("/conversation/{missing_id}"),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "不存在与无权必须同码，不泄露资源存在性（ADR-059 决策 2）：{json}"
    );
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 列表_仅返回本人名下会话() {
    let cfg = load_config();
    let fx = setup(&cfg).await;
    let mine = insert_conversation(&fx.db, TENANT_A, USER_ME, "列表回归-本人").await;
    let other = insert_conversation(&fx.db, TENANT_A, USER_OTHER, "列表回归-他人").await;

    let (status, json) = send(&fx.app, &fx.me, Method::GET, "/conversation/list", None).await;
    assert_eq!(status, StatusCode::OK, "列表应 200：{json}");

    let items = json["items"].as_array().expect("items 应为数组");
    let other_id = other.to_string();
    assert!(
        items
            .iter()
            .all(|it| it["user_id"].as_str() == Some(USER_ME.to_string().as_str())),
        "列表必须只含本人名下会话（回归，ADR-059 决策 1）：{json}"
    );
    assert!(
        items.iter().all(|it| it["id"].as_str() != Some(other_id.as_str())),
        "列表不得包含他人会话：{json}"
    );
    assert!(
        items.iter().any(|it| it["id"].as_str() == Some(mine.to_string().as_str())),
        "列表应包含本人会话：{json}"
    );

    // 管理员同样不豁免：tenant_admin 也只看得到本人名下会话
    let (status, json) = send(
        &fx.app,
        &fx.tenant_admin,
        Method::GET,
        "/conversation/list",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "管理员列表应 200：{json}");
    let items = json["items"].as_array().expect("items 应为数组");
    assert!(
        items.iter().all(|it| it["id"].as_str() != Some(other_id.as_str())),
        "管理员列表同样不得包含他人会话：{json}"
    );

    cleanup_conversation(&fx.db, mine).await;
    cleanup_conversation(&fx.db, other).await;
}
