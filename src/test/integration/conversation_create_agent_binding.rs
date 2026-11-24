//! create handler 归属校验集成测试（ADR-032 / plan 23 步骤 5）。
//!
//! 走真实 HTTP router + JWT 认证，验证 `create_conversation` 对可选 `agent_id`
//! 的绑定校验与落库。需活体 PostgreSQL + Redis（`#[ignore]`，沿用 chat_stop_smoke
//! 模式）：创建会话成功落库 / 同租户他人 owner 可绑定 / 禁用 422 / 空 model 422 /
//! 不存在 422 / 不传 agent_id 维持现状。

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
use crate::shared::models::agent::agent_def::{self, Entity as AgentDefEntity};
use crate::shared::models::base;
use crate::shared::models::chat::conversation::{self, Entity as ConversationEntity};
use crate::shared::schema::system::UserRole;

const TENANT: i64 = 0;
const USER: i64 = 1;
const OTHER_USER: i64 = 2;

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
    let redis_pool = crate::shared::redis::connector::create_pool(&cfg.redis)
        .expect("创建 Redis 池失败");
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

/// 仅挂载 conversation namespace + jwt_auth 的最小 Router（不接 role_auth，聚焦校验）。
fn build_app(state: AppState) -> Router {
    Router::new()
        .merge(conversation_ns::group().initialize(Router::new()))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::gateway::middleware::jwt::jwt_auth,
        ))
        .with_state(state)
}

/// 发起 POST /conversation/create 请求，返回 (状态码, 响应 JSON)。
async fn post_create(
    app: Router,
    token: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/conversation/create")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .expect("构造请求失败");
    let resp = app.clone().oneshot(req).await.expect("请求失败");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 8192)
        .await
        .expect("读取响应体失败");
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// 插入一个 agent 定义（owner / enabled / model_id 可配），返回 id。
async fn insert_agent(
    db: &DatabaseConnection,
    owner: i64,
    enabled: bool,
    model_id: i64,
) -> i64 {
    let res = agent_def::ActiveModel {
        tenant_id: Set(TENANT),
        owner_user_id: Set(owner),
        name: Set("create-校验-agent".into()),
        description: Set("test".into()),
        system_prompt: Set("工作流指令".into()),
        model_id: Set(model_id),
        max_turns: Set(10),
        max_cost_cny: Set(1.0),
        enabled: Set(enabled),
        ..Default::default()
    }
    .insert(db)
    .await
    .expect("插入 agent 失败");
    res.id
}

async fn cleanup_agent(db: &DatabaseConnection, id: i64) {
    let _ = AgentDefEntity::delete_many()
        .filter(agent_def::Column::Id.eq(id))
        .exec(db)
        .await;
}

async fn cleanup_conversation(db: &DatabaseConnection, id: i64) {
    let _ = ConversationEntity::delete_many()
        .filter(conversation::Column::Id.eq(id))
        .exec(db)
        .await;
}

/// 一次请求的便捷夹具：建 state/app/token + 插入 agent，返回 (app, token, db, agent_id)。
async fn setup(
    cfg: &AppConfig,
    agent_owner: i64,
    agent_enabled: bool,
    agent_model_id: i64,
) -> (Router, String, DatabaseConnection, i64) {
    base::init_snowflake(1, 1);
    let db = test_db(cfg).await;
    let state = make_state(cfg).await;
    let token = issue_token(&state, USER, TENANT, "tester", UserRole::User).unwrap();
    let app = build_app(state);
    let agent_id = insert_agent(&db, agent_owner, agent_enabled, agent_model_id).await;
    (app, token, db, agent_id)
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 创建对话_绑定合法agent_落库成功() {
    let cfg = load_config();
    let (app, token, db, agent_id) = setup(&cfg, USER, true, 1001).await;
    let (status, json) = post_create(
        app,
        &token,
        serde_json::json!({"title": "t", "model": "conv-model", "agent_id": agent_id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "绑定合法 agent 应创建成功：{json}");
    assert_eq!(
        json["agent_id"].as_str(),
        Some(agent_id.to_string().as_str()),
        "返回 agent_id 应为雪花 string"
    );
    // 会话已落库，可读到一致的 agent_id
    let persisted = ConversationEntity::find_by_id(
        json["id"].as_str().and_then(|s| s.parse::<i64>().ok()).unwrap(),
    )
    .one(&db)
    .await
    .unwrap()
    .expect("会话应已落库");
    assert_eq!(persisted.agent_id, Some(agent_id));
    cleanup_conversation(&db, persisted.id).await;
    cleanup_agent(&db, agent_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 创建对话_绑定同租户他人agent_成功() {
    let cfg = load_config();
    // 他人（OTHER_USER）在同一租户（TENANT）下创建的 agent → 同租户任意用户可绑定
    let (app, token, db, agent_id) = setup(&cfg, OTHER_USER, true, 1001).await;
    let (status, json) = post_create(
        app,
        &token,
        serde_json::json!({"title": "t", "model": "m", "agent_id": agent_id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "同租户他人 agent 应可绑定创建成功：{json}");
    if let Some(id) = json["id"].as_str().and_then(|s| s.parse::<i64>().ok()) {
        cleanup_conversation(&db, id).await;
    }
    cleanup_agent(&db, agent_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 创建对话_绑定禁用agent_422拒绝() {
    let cfg = load_config();
    let (app, token, db, agent_id) = setup(&cfg, USER, false, 1001).await;
    let (status, json) = post_create(
        app,
        &token,
        serde_json::json!({"title": "t", "model": "m", "agent_id": agent_id}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "禁用 agent 应 422：{json}");
    cleanup_agent(&db, agent_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 创建对话_绑定空model_422拒绝() {
    let cfg = load_config();
    let (app, token, db, agent_id) = setup(&cfg, USER, true, 0).await;
    let (status, json) = post_create(
        app,
        &token,
        serde_json::json!({"title": "t", "model": "m", "agent_id": agent_id}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "空 model agent 应 422：{json}");
    cleanup_agent(&db, agent_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 创建对话_绑定不存在agent_422拒绝() {
    let cfg = load_config();
    let db = test_db(&cfg).await;
    let state = make_state(&cfg).await;
    let token = issue_token(&state, USER, TENANT, "tester", UserRole::User).unwrap();
    let app = build_app(state);
    // 用一个超大雪花 id，保证不存在
    let missing_id = 799999999999999999_i64;
    let (status, json) = post_create(
        app,
        &token,
        serde_json::json!({"title": "t", "model": "m", "agent_id": missing_id}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "不存在 agent 应 422：{json}");
    let _ = db;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 创建对话_不传agent_id_维持现状() {
    let cfg = load_config();
    base::init_snowflake(1, 1);
    let db = test_db(&cfg).await;
    let state = make_state(&cfg).await;
    let token = issue_token(&state, USER, TENANT, "tester", UserRole::User).unwrap();
    let app = build_app(state);
    let (status, json) =
        post_create(app, &token, serde_json::json!({"title": "t", "model": "m"})).await;
    assert_eq!(status, StatusCode::OK, "不传 agent_id 应维持现状：{json}");
    assert!(
        json["agent_id"].is_null(),
        "未绑定 agent 的会话 agent_id 应为 null：{json}"
    );
    if let Some(id) = json["id"].as_str().and_then(|s| s.parse::<i64>().ok()) {
        cleanup_conversation(&db, id).await;
    }
}