//! 真库冒烟：事务性 checkpoint（单事务回滚）与 resume 恢复。
//!
//! 覆盖最高风险路径：
//! - `checkpoint()` 四类写（消息 + 工具审计 + run 快照 + 会话状态）必须全部落在同一
//!   事务内——外部事务回滚后应无任何残留（对应 `agent-contract.md` §7）。
//! - `load_checkpoint()` 恢复执行现场（status / turn / cost_usd / 消息窗口）。
//!
//! 依赖活体 PostgreSQL（已执行全部迁移），默认 `#[ignore]` 手动运行：
//! ```bash
//! cargo test --lib -- integration::checkpoint_smoke --ignored --nocapture
//! ```

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::agent::store::{CheckpointDelta, ConversationContext, ToolExecRecord};
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::models::agent::{run_snapshot, tool_execution};
use crate::shared::models::chat::{conversation, message};
use crate::shared::schema::chat::{Message, MessageRole};

/// 从 `src/shared/config/config.toml` 加载完整配置。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

/// 插入一条自包含的测试会话（不依赖现网数据），返回会话 ID。
async fn insert_test_conversation(db: &sea_orm::DatabaseConnection) -> i64 {
    // 测试二进制不经 main.rs，需显式初始化雪花 ID 生成器（重复调用幂等）
    crate::shared::models::base::init_snowflake(1, 1);
    let active = conversation::ActiveModel {
        tenant_id: Set(0),
        user_id: Set(1),
        title: Set("集成冒烟-临时会话".into()),
        model_id: Set(Some(1001)),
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

/// 构造一轮 checkpoint 载荷。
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

/// 构造一轮会失败的 checkpoint 载荷：tool_name 超长（> varchar(255)），
/// 使工具审计插入在消息写入之后失败，验证整体回滚。
fn failing_delta() -> CheckpointDelta {
    let mut delta = sample_delta("running", 1, 0.01);
    delta.tool_executions[0].tool_name = "x".repeat(300);
    delta
}

/// 清理测试数据（按会话 ID 硬删，保持测试库干净）。
async fn cleanup(db: &sea_orm::DatabaseConnection, conv_id: i64) {
    let _ = tool_execution::Entity::delete_many()
        .filter(tool_execution::Column::ConversationId.eq(conv_id))
        .exec(db)
        .await;
    let _ = message::Entity::delete_many()
        .filter(message::Column::ConversationId.eq(conv_id))
        .exec(db)
        .await;
    let _ = run_snapshot::Entity::delete_many()
        .filter(run_snapshot::Column::ConversationId.eq(conv_id))
        .exec(db)
        .await;
    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(conv_id))
        .exec(db)
        .await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn checkpoint_任一写失败_整体回滚无残留() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;
    let ctx = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");

    // 工具审计插入失败（tool_name 超长）应触发整体回滚，且返回错误
    let err = ctx.checkpoint(&failing_delta()).await;
    assert!(err.is_err(), "超长 tool_name 的 checkpoint 应失败");

    // 断言四类写全部无残留（消息在审计之前写入，也应一并回滚）
    let snap = run_snapshot::Entity::find()
        .filter(run_snapshot::Column::ConversationId.eq(conv_id))
        .one(&db)
        .await
        .expect("查询 run 快照失败");
    assert!(snap.is_none(), "回滚后不应存在 run 快照");

    let msgs = message::Entity::find()
        .filter(message::Column::ConversationId.eq(conv_id))
        .all(&db)
        .await
        .expect("查询消息失败");
    assert!(msgs.is_empty(), "回滚后不应残留消息");

    let audits = tool_execution::Entity::find()
        .filter(tool_execution::Column::ConversationId.eq(conv_id))
        .all(&db)
        .await
        .expect("查询工具审计失败");
    assert!(audits.is_empty(), "回滚后不应残留工具审计");

    let conv = conversation::Entity::find_by_id(conv_id)
        .one(&db)
        .await
        .expect("查询会话失败")
        .expect("会话应存在");
    assert_eq!(conv.status, "active", "回滚后会话状态应保持原值");
    assert_eq!(conv.total_turns, 0, "回滚后轮次应保持原值");

    cleanup(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn resume_写快照后恢复执行现场() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;
    let ctx = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");

    // 提交一个 completed 快照，再模拟崩溃后恢复
    ctx.checkpoint(&sample_delta("completed", 3, 0.05))
        .await
        .expect("checkpoint 失败");

    let restore = ctx
        .load_checkpoint(20)
        .await
        .expect("load_checkpoint 失败");
    assert_eq!(restore.status, "completed", "应恢复 completed 状态");
    assert_eq!(restore.batch, 1, "应恢复批次（sample_delta batch=1）");
    assert_eq!(restore.turn, 3, "应恢复 batch 内轮次");
    assert_eq!(restore.total_turns, 3, "应恢复会话累计轮次");
    assert_eq!(restore.cost_usd, 0.05, "应恢复成本");
    assert!(
        !restore.messages.is_empty(),
        "消息窗口应随恢复加载（历史消息可恢复）"
    );

    cleanup(&db, conv_id).await;
}
