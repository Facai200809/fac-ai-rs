//! 挂起恢复决策读写集成测试（演进重构 batch 02，步骤 5）。
//!
//! 依赖活体 PostgreSQL（含 `agent_resume_decisions` 表，需先执行迁移），默认 `#[ignore]`。
//! 手动运行：
//! ```bash
//! cargo test --lib -- tmp::resume_decisions --ignored --nocapture
//! ```
//!
//! 对应契约：`agent-contract.md` §10（resume 运行保证）、`database-contract.md` §5（决策表）。

use crate::agent::store::ConversationContext;
use crate::agent::{ResumeAction, ResumeDecision, ResumeMode};
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;

/// 从 `src/shared/config/config.toml` 加载完整配置。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

/// 创建一个带身份的 ConversationContext（复用现网测试库的会话数据）
async fn prepare_ctx(db: &sea_orm::DatabaseConnection, conv_id: i64) -> ConversationContext {
    ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败（请确保 conversation 存在）")
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn 决策写入读取消费_全链路() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("连接失败");
    let ctx = prepare_ctx(&db, 1).await;

    // 写入两条决策：resume+use_result / cancel
    let decisions = vec![
        ResumeDecision {
            tool_use_id: "call_ask_1".into(),
            action: ResumeAction::Resume,
            mode: ResumeMode::UseResult,
            value: Some(serde_json::json!("用户名是 Alice")),
        },
        ResumeDecision {
            tool_use_id: "call_ask_2".into(),
            action: ResumeAction::Cancel,
            mode: ResumeMode::UseResult,
            value: None,
        },
    ];
    ctx.save_resume_decisions(&decisions)
        .await
        .expect("写入决策失败");

    // 读取：字段完整映射
    let loaded = ctx.load_pending_decisions().await.expect("读取决策失败");
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].tool_use_id, "call_ask_1");
    assert_eq!(loaded[0].action, ResumeAction::Resume);
    assert_eq!(loaded[0].mode, ResumeMode::UseResult);
    assert_eq!(loaded[0].value, Some(serde_json::json!("用户名是 Alice")));
    assert_eq!(loaded[1].tool_use_id, "call_ask_2");
    assert_eq!(loaded[1].action, ResumeAction::Cancel);

    // 幂等：同一 tool_use_id 重复写入 → upsert（更新而非新增）
    ctx.save_resume_decisions(&[ResumeDecision {
        tool_use_id: "call_ask_1".into(),
        action: ResumeAction::Resume,
        mode: ResumeMode::Replay,
        value: None,
    }])
    .await
    .expect("幂等写入失败");

    let loaded = ctx.load_pending_decisions().await.expect("读取失败");
    assert_eq!(loaded.len(), 2, "幂等 upsert 后仍应为 2 条");
    assert_eq!(loaded[0].mode, ResumeMode::Replay, "最后一次写入生效");

    // 消费：软删全部未消费决策
    ctx.consume_decisions().await.expect("消费决策失败");
    let loaded = ctx.load_pending_decisions().await.expect("读取失败");
    assert!(loaded.is_empty(), "消费后应无未消费决策");
}
