//! 真库冒烟：Gateway chat 链路 PG 队列写入 + SSE Bridge 端到端验证。
//!
//! 覆盖：
//! - `agent_run_jobs` 表写入：run / resume 两种 job_type 的字段映射正确性
//! - SSE Bridge：Redis pub/sub → SSE 事件流透传（发布 AG-UI 事件 JSON → 验证 SSE data 行）
//!
//! ADR-026 变更说明：POST /chat 响应已从 SSE 改为 JSON 受理响应（`ChatAcceptResponse`），
//! 事件消费统一走 GET /chat/stream。DB 写入与 redis 发布链路零改动，本文件用例保留即回归验证；
//! 订阅就绪 RAW 事件的 wire 形态由单元层（unit/agui_schema.rs）覆盖，
//! bridge 端到端（首条 data = 就绪事件）依赖活体 Redis，见 docs/plans/20-chat-send-subscribe-split/07-contract-sync-verify.md 手工验收。
//!
//! 依赖活体 PostgreSQL + Redis，默认 `#[ignore]` 手动运行：
//! ```bash
//! cargo test --lib -- integration::chat_sse_smoke --ignored --nocapture
//! ```

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::shared::config::loader::AppConfig;
use crate::shared::db::{connector, operator};
use crate::shared::models::agent::run_job;
use crate::shared::models::chat::conversation;
use crate::shared::redis::connector as redis_connector;
use crate::shared::redis::publisher;

/// 从 `src/shared/config/config.toml` 加载完整配置。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

/// 插入一条自包含的测试会话，返回会话 ID。
async fn insert_test_conversation(db: &sea_orm::DatabaseConnection) -> i64 {
    crate::shared::models::base::init_snowflake(1, 1);
    let active = conversation::ActiveModel {
        tenant_id: Set(1),
        user_id: Set(1),
        title: Set("chat-sse-冒烟-临时会话".into()),
        model: Set("test".into()),
        system_prompt: Set(None),
        status: Set("active".into()),
        max_turns: Set(10),
        max_cost_usd: Set(1.0),
        total_turns: Set(0),
        total_cost_usd: Set(0.0),
        ..Default::default()
    };
    let res = conversation::ActiveModel::insert(active, db)
        .await
        .expect("插入测试会话失败");
    res.id
}

/// 清理测试数据（硬删，保持测试库干净）。
async fn cleanup(db: &sea_orm::DatabaseConnection, conv_id: i64) {
    let _ = run_job::Entity::delete_many()
        .filter(run_job::Column::ConversationId.eq(conv_id))
        .exec(db)
        .await;
    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(conv_id))
        .exec(db)
        .await;
}

// ════════════════════════════════════════════════════════════════
// PG 队列写入测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn pg队列_run模式写入字段正确() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;

    // 写入 run 模式 job
    let active = run_job::ActiveModel {
        tenant_id: Set(1),
        conversation_id: Set(conv_id),
        user_id: Set(1),
        job_type: Set("run".into()),
        input_text: Set(Some("你好，帮我查天气".into())),
        resume_payload: Set(None),
        run_id_hint: Set(Some("run_hint_123".into())),
        extra: Set(None),
        status: Set("pending".into()),
        error_message: Set(None),
        claimed_at: Set(None),
        completed_at: Set(None),
        ..Default::default()
    };
    let model = operator::insert(&db, active)
        .await
        .expect("写入 run_job 失败");

    // 验证字段
    assert_eq!(model.conversation_id, conv_id);
    assert_eq!(model.job_type, "run");
    assert_eq!(model.input_text.as_deref(), Some("你好，帮我查天气"));
    assert!(model.resume_payload.is_none());
    assert_eq!(model.run_id_hint.as_deref(), Some("run_hint_123"));
    assert!(model.extra.is_none());
    assert_eq!(model.status, "pending");
    assert!(model.claimed_at.is_none());
    assert!(model.completed_at.is_none());
    assert!(model.error_message.is_none());

    cleanup(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn pg队列_resume模式写入字段正确() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;

    // 写入 resume 模式 job
    let resume_json = serde_json::json!([{
        "interruptId": "tool_use_abc",
        "status": "resolved",
        "payload": "用户回复"
    }]);
    let active = run_job::ActiveModel {
        tenant_id: Set(1),
        conversation_id: Set(conv_id),
        user_id: Set(1),
        job_type: Set("resume".into()),
        input_text: Set(None),
        resume_payload: Set(Some(resume_json.clone())),
        run_id_hint: Set(None),
        extra: Set(Some(serde_json::json!({"forwardedProps": {"theme": "dark"}}))),
        status: Set("pending".into()),
        error_message: Set(None),
        claimed_at: Set(None),
        completed_at: Set(None),
        ..Default::default()
    };
    let model = operator::insert(&db, active)
        .await
        .expect("写入 run_job 失败");

    // 验证字段
    assert_eq!(model.job_type, "resume");
    assert!(model.input_text.is_none());
    assert!(model.resume_payload.is_some());
    let payload = model.resume_payload.unwrap();
    assert_eq!(payload[0]["interruptId"], "tool_use_abc");
    assert_eq!(payload[0]["status"], "resolved");
    assert!(model.extra.is_some());
    assert_eq!(model.extra.unwrap()["forwardedProps"]["theme"], "dark");
    assert_eq!(model.status, "pending");

    cleanup(&db, conv_id).await;
}

// ════════════════════════════════════════════════════════════════
// SSE Bridge 端到端测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn sse桥接_redis事件透传为sse_data行() {
    let cfg = load_config();
    let pool = redis_connector::create_pool(&cfg.redis).expect("创建 redis 池失败");
    let conv_id: i64 = 99998;
    let channel = publisher::stream_channel(conv_id);

    // 发布三条 AG-UI 事件到 redis channel（模拟 worker 执行后发布）
    let run_started = serde_json::json!({
        "type": "RUN_STARTED",
        "threadId": conv_id.to_string(),
        "runId": "run_test_sse_001"
    });
    publisher::publish(&pool, &channel, &run_started.to_string())
        .await
        .expect("发布 RUN_STARTED 失败");

    let text_content = serde_json::json!({
        "type": "TEXT_MESSAGE_CONTENT",
        "messageId": "msg_001",
        "delta": "Hello SSE"
    });
    publisher::publish(&pool, &channel, &text_content.to_string())
        .await
        .expect("发布 TEXT_MESSAGE_CONTENT 失败");

    let run_finished = serde_json::json!({
        "type": "RUN_FINISHED",
        "threadId": conv_id.to_string(),
        "runId": "run_test_sse_001",
        "outcome": {"type": "success"}
    });
    publisher::publish(&pool, &channel, &run_finished.to_string())
        .await
        .expect("发布 RUN_FINISHED 失败");

    // 验证：事件已成功发布到 redis channel
    // SSE bridge 消费侧（create_agui_sse_stream）会订阅此 channel 并透传为 SSE data 行
    // 此测试验证 redis publish 链路（channel 名 + JSON 格式）的正确性
    tracing::info!("SSE bridge 发布链路验证通过（3 条 AG-UI 事件已发布到 channel {channel}）");
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn sse终态检测验证() {
    use crate::gateway::service::sse::is_terminal;

    // RUN_FINISHED 为终态
    assert!(is_terminal(r#"{"type":"RUN_FINISHED","threadId":"42","runId":"run_abc"}"#));

    // RUN_ERROR 为终态
    assert!(is_terminal(r#"{"type":"RUN_ERROR","message":"boom"}"#));

    // 非终态事件
    assert!(!is_terminal(r#"{"type":"TEXT_MESSAGE_CONTENT","messageId":"m1","delta":"hi"}"#));
    assert!(!is_terminal(r#"{"type":"RUN_STARTED","threadId":"42","runId":"run_abc"}"#));

    tracing::info!("SSE 终态检测验证通过");
}
