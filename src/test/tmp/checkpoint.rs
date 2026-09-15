//! 事务性 checkpoint 集成测试（演进重构 batch 01，步骤 1+2）。
//!
//! 依赖活体 PostgreSQL（含 `agent_run_snapshots` 表，需先执行迁移），默认 `#[ignore]`。
//! 手动运行：
//! ```bash
//! cargo test --lib -- tmp::checkpoint --ignored --nocapture
//! ```
//!
//! 对应契约：`agent-contract.md` §7（checkpoint 唯一写入口）、`database-contract.md` §5。

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::agent::store::{CheckpointDelta, ConversationContext, ToolExecRecord};
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::db::operator;
use crate::shared::models::agent::run_snapshot;
use crate::shared::models::chat::conversation;
use crate::shared::schema::chat::{Message, MessageRole};

/// 从 `src/shared/config/config.toml` 加载完整配置。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

/// 创建一个带身份的 ConversationContext（复用现网测试库的会话数据）
///
/// 若库中无 conversation 记录，则 `ConversationContext::new` 会报错——测试前需
/// 手工准备一条 conversation（或使用已有 ID 调整）。
async fn prepare_ctx(db: &sea_orm::DatabaseConnection, conv_id: i64) -> ConversationContext {
    ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败（请确保 conversation 存在）")
}

/// 构造一轮 checkpoint 载荷
fn sample_delta(status: &'static str, turn: i32, cost: f64) -> CheckpointDelta {
    CheckpointDelta {
        messages: vec![
            (Message::user("你好").with_coord(1, turn), Some(1), Some(turn)),
            (
                Message {
                    role: MessageRole::Assistant,
                    content: vec![crate::shared::schema::chat::ContentBlock::Text {
                        text: "你好！有什么可以帮你？".into(),
                    }],
                    batch: Some(1),
                    turn: Some(turn),
                },
                Some(1),
                Some(turn),
            ),
        ],
        tool_executions: vec![ToolExecRecord {
            batch: 1,
            turn,
            tool_name: "web_search".into(),
            tool_use_id: Some("call_1".into()),
            args: serde_json::json!({"query": "test"}),
            result_summary: "ok".into(),
            is_error: false,
            denied_by_hook: None,
            duration_ms: 12,
        }],
        artifacts: Vec::new(),
        status,
        batch: 1,
        turn,
        total_turns: turn,
        cost_usd: cost,
        state: None,
        summary: None,
    }
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn checkpoint_写入消息审计快照与会话状态_单事务成功() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("连接失败");
    let ctx = prepare_ctx(&db, 1).await;

    // checkpoint 内部经 operator::begin 开启事务；此处显式验证事务辅助可用
    let tx = operator::begin(&db).await.expect("operator::begin 失败");
    tx.rollback().await.expect("回滚失败");

    let delta = sample_delta("running", 1, 0.01);
    ctx.checkpoint(&delta).await.expect("checkpoint 失败");

    // run 快照已写入
    let snap = run_snapshot::Entity::find()
        .filter(run_snapshot::Column::ConversationId.eq(1))
        .filter(run_snapshot::Column::DeletedAt.is_null())
        .one(&db)
        .await
        .expect("查询快照失败");
    let snap = snap.expect("应存在 run 快照");
    assert_eq!(snap.status, "running");
    assert_eq!(snap.turn, 1);
    assert_eq!(snap.cost_usd, 0.01);

    // 会话状态已同步
    let conv = conversation::Entity::find_by_id(1)
        .one(&db)
        .await
        .expect("查询会话失败")
        .expect("会话应存在");
    assert_eq!(conv.status, "running");
    assert_eq!(conv.total_turns, 1);
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn load_checkpoint_无快照时返回默认执行现场但消息仍可恢复() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("连接失败");
    let ctx = prepare_ctx(&db, 1).await;

    let restore = ctx.load_checkpoint(20).await.expect("load_checkpoint 失败");

    // 无快照（首次）→ 默认值
    assert_eq!(restore.status, "active");
    assert_eq!(restore.turn, 0);
    assert_eq!(restore.cost_usd, 0.0);
    // 消息窗口始终加载（历史消息可恢复）
    assert!(!restore.messages.is_empty());
    // 首条非 system（system 被跳过）
    assert!(!restore
        .messages
        .iter()
        .any(|m| matches!(m.role, MessageRole::System)));
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn load_checkpoint_有快照时恢复执行现场() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("连接失败");
    let ctx = prepare_ctx(&db, 1).await;

    // 先写一个 completed 快照，再恢复
    let delta = sample_delta("completed", 3, 0.05);
    ctx.checkpoint(&delta).await.expect("checkpoint 失败");

    let restore = ctx.load_checkpoint(20).await.expect("load_checkpoint 失败");
    assert_eq!(restore.status, "completed");
    assert_eq!(restore.turn, 3);
    assert_eq!(restore.cost_usd, 0.05);
}
