//! 用户文件上传集成冒烟（ADR-053）——POST /upload/{conversation_id}。
//!
//! 走真实 HTTP router + JWT 认证，验证上传链路：
//! - 合法用户上传 → 200，返回 workspace 相对路径 `uploads/<文件名>`，文件真实落盘
//! - 扩展名不在白名单 → 422
//! - 无权访问他人会话 → 401
//! - conversation 不存在 → 404
//! - 重名上传 → 追加雪花 ID 后缀，不覆盖
//! - 上传后 chat 消息携带 file 块可反序列化（wire 契约）
//!
//! 需活体 PostgreSQL + Redis（`#[ignore]`，沿用 conversation_create_agent_binding 模式）。

// selfcheck:ignore-coverage — 集成测试需活体 PG + Redis，#[ignore] 默认跳过

use std::path::Path;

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
use crate::shared::models::chat::message::{self, Entity as MessageEntity};
use crate::shared::schema::agui::RunAgentInput;
use crate::shared::schema::chat::ContentBlock;
use crate::shared::schema::system::UserRole;

const TENANT: i64 = 0;
const USER: i64 = 1;
const OTHER_USER: i64 = 2;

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

/// 最小 Router：会话 namespace（建会话）+ jwt_auth（对齐 build_app 惯例）。
fn build_app(state: AppState) -> Router {
    Router::new()
        .merge(conversation_ns::group().initialize(Router::new()))
        .route(
            "/upload/{conversation_id}",
            axum::routing::post(crate::gateway::handler::business::upload::upload_file),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::gateway::middleware::jwt::jwt_auth,
        ))
        .with_state(state)
}

/// 插入一条测试会话（owner/tenant 可配），返回会话 ID。
async fn insert_test_conversation(
    db: &DatabaseConnection,
    user_id: i64,
    tenant_id: i64,
) -> i64 {
    base::init_snowflake(1, 1);
    let active = conversation::ActiveModel {
        tenant_id: Set(tenant_id),
        user_id: Set(user_id),
        title: Set("upload-冒烟-临时会话".into()),
        model_id: Set(Some(1001)),
        system_prompt: Set(None),
        status: Set("active".into()),
        max_turns: Set(10),
        max_cost_cny: Set(1.0),
        total_turns: Set(0),
        total_cost_cny: Set(0.0),
        ..Default::default()
    };
    let res = conversation::ActiveModel::insert(active, db)
        .await
        .expect("插入测试会话失败");
    res.id
}

async fn cleanup_conversation(db: &DatabaseConnection, id: i64) {
    let _ = MessageEntity::delete_many()
        .filter(message::Column::ConversationId.eq(id))
        .exec(db)
        .await;
    let _ = ConversationEntity::delete_many()
        .filter(conversation::Column::Id.eq(id))
        .exec(db)
        .await;
}

/// 构造 multipart/form-data 请求体（单文件字段 `file`）。
fn multipart_body(filename: &str, content: &str) -> (String, Body) {
    let boundary = "----tracetestboundary123456";
    let mut body = String::new();
    body.push_str(&format!("--{boundary}\r\n"));
    body.push_str(&format!(
        "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n"
    ));
    body.push_str("Content-Type: application/octet-stream\r\n\r\n");
    body.push_str(content);
    body.push_str(&format!("\r\n--{boundary}--\r\n"));
    let content_type = format!("multipart/form-data; boundary={boundary}");
    (content_type, Body::from(body))
}

/// 发起 POST /upload/{conversation_id}，返回 (状态码, 响应 JSON)。
async fn post_upload(
    app: Router,
    token: &str,
    conversation_id: i64,
    filename: &str,
    content: &str,
) -> (StatusCode, serde_json::Value) {
    let (content_type, body) = multipart_body(filename, content);
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/upload/{conversation_id}"))
        .header("content-type", content_type)
        .header("authorization", format!("Bearer {token}"))
        .body(body)
        .expect("构造请求失败");
    let resp = app.clone().oneshot(req).await.expect("请求失败");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 8192)
        .await
        .expect("读取响应体失败");
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 上传文件_返回相对路径且落盘() {
    let cfg = load_config();
    base::init_snowflake(1, 1);
    let db = test_db(&cfg).await;
    let state = make_state(&cfg).await;
    let token = issue_token(&state, USER, TENANT, "tester", UserRole::User).unwrap();
    let app = build_app(state);
    let conv_id = insert_test_conversation(&db, USER, TENANT).await;

    let (status, json) = post_upload(app.clone(), &token, conv_id, "report.md", "# 测试报告\n内容").await;
    assert_eq!(status, StatusCode::OK, "合法上传应成功：{json}");
    let path = json["path"].as_str().expect("应返回 path").to_string();
    assert_eq!(path, "uploads/report.md", "路径应为 uploads/ 相对路径：{json}");
    assert_eq!(json["filename"], "report.md");

    // 文件真实落盘到 {workspace_root}/conv-{id}/uploads/
    let full = Path::new(&cfg.agent.workspace)
        .join(format!("conv-{conv_id}"))
        .join(&path);
    assert!(full.exists(), "文件应落盘：{full:?}");
    let content = std::fs::read_to_string(&full).expect("读回文件失败");
    assert_eq!(content, "# 测试报告\n内容");

    let _ = std::fs::remove_file(&full);
    let _ = std::fs::remove_dir_all(
        Path::new(&cfg.agent.workspace).join(format!("conv-{conv_id}")),
    );
    cleanup_conversation(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 上传文件_扩展名白名单外422() {
    let cfg = load_config();
    base::init_snowflake(1, 1);
    let db = test_db(&cfg).await;
    let state = make_state(&cfg).await;
    let token = issue_token(&state, USER, TENANT, "tester", UserRole::User).unwrap();
    let app = build_app(state);
    let conv_id = insert_test_conversation(&db, USER, TENANT).await;

    // 恶意扩展名（.exe 不在白名单）→ 422
    let (status, json) = post_upload(app.clone(), &token, conv_id, "malware.exe", "MZ...").await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "白名单外扩展名应 422：{json}"
    );

    cleanup_conversation(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 上传文件_无权访问他人会话401() {
    let cfg = load_config();
    base::init_snowflake(1, 1);
    let db = test_db(&cfg).await;
    let state = make_state(&cfg).await;
    let token = issue_token(&state, USER, TENANT, "tester", UserRole::User).unwrap();
    let app = build_app(state);
    // 他人（OTHER_USER）的会话
    let conv_id = insert_test_conversation(&db, OTHER_USER, TENANT).await;

    let (status, json) = post_upload(app.clone(), &token, conv_id, "report.md", "x").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "无权上传应 401：{json}");

    cleanup_conversation(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 上传文件_会话不存在404() {
    let cfg = load_config();
    base::init_snowflake(1, 1);
    let db = test_db(&cfg).await;
    let state = make_state(&cfg).await;
    let token = issue_token(&state, USER, TENANT, "tester", UserRole::User).unwrap();
    let app = build_app(state);

    let missing_id = 799999999999999999_i64;
    let (status, json) = post_upload(app.clone(), &token, missing_id, "report.md", "x").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "会话不存在应 404：{json}");
    let _ = db;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 上传文件_重名追加后缀不覆盖() {
    let cfg = load_config();
    base::init_snowflake(1, 1);
    let db = test_db(&cfg).await;
    let state = make_state(&cfg).await;
    let token = issue_token(&state, USER, TENANT, "tester", UserRole::User).unwrap();
    let app = build_app(state);
    let conv_id = insert_test_conversation(&db, USER, TENANT).await;

    let (status, json) = post_upload(app.clone(), &token, conv_id, "same.md", "v1").await;
    assert_eq!(status, StatusCode::OK, "首次上传应成功：{json}");
    let p1 = json["path"].as_str().unwrap().to_string();
    assert_eq!(p1, "uploads/same.md");

    let (status, json) = post_upload(app.clone(), &token, conv_id, "same.md", "v2").await;
    assert_eq!(status, StatusCode::OK, "重名上传应成功（不覆盖）：{json}");
    let p2 = json["path"].as_str().unwrap().to_string();
    assert_ne!(p1, p2, "重名文件应追加后缀避免覆盖：p1={p1} p2={p2}");

    // 两文件内容各自完整
    let dir = Path::new(&cfg.agent.workspace).join(format!("conv-{conv_id}/uploads"));
    let f1 = dir.join(p1.trim_start_matches("uploads/"));
    let f2 = dir.join(p2.trim_start_matches("uploads/"));
    assert_eq!(std::fs::read_to_string(&f1).unwrap(), "v1");
    assert_eq!(std::fs::read_to_string(&f2).unwrap(), "v2");

    let _ = std::fs::remove_dir_all(
        Path::new(&cfg.agent.workspace).join(format!("conv-{conv_id}")),
    );
    cleanup_conversation(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn 上传后chat消息file块wire契约() {
    // 不依赖真实 run 执行，仅验证「上传返回的相对路径 → file 块 → RunAgentInput 反序列化」链路
    let cfg = load_config();
    base::init_snowflake(1, 1);
    let db = test_db(&cfg).await;
    let state = make_state(&cfg).await;
    let token = issue_token(&state, USER, TENANT, "tester", UserRole::User).unwrap();
    let app = build_app(state);
    let conv_id = insert_test_conversation(&db, USER, TENANT).await;

    // 扩展名须落在写入侧白名单 `ALLOWED_ARTIFACT_EXTENSIONS` 内（`/upload` 复用同一事实源）：
    // 此处只验「相对路径 → chat file 块 → RunAgentInput 反序列化」链路，与文件类型无关；
    // 取 `.csv`（2026-09-29 起已纳入白名单，展示侧同样放行——见策略 artifact.rs，ADR-044）。
    let (status, json) = post_upload(app.clone(), &token, conv_id, "data.csv", "a,b\n1,2").await;
    assert_eq!(status, StatusCode::OK, "上传应成功：{json}");
    let path = json["path"].as_str().unwrap().to_string();

    // 前端把相对路径放进 chat file 块（对齐 spec/api-contract ADR-053 wire 契约）
    let input_json = serde_json::json!({
        "threadId": conv_id.to_string(),
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": "帮我看看这个文件"},
                {"type": "file", "path": path}
            ]
        }]
    });
    let input: RunAgentInput = serde_json::from_value(input_json).expect("file 块应可反序列化");
    let blocks = &input.messages[0].content;
    assert_eq!(blocks.len(), 2);
    assert!(matches!(blocks[0], ContentBlock::Text { .. }));
    assert!(matches!(&blocks[1], ContentBlock::File { path: p } if p == &path));

    let _ = std::fs::remove_dir_all(
        Path::new(&cfg.agent.workspace).join(format!("conv-{conv_id}")),
    );
    cleanup_conversation(&db, conv_id).await;
}
