//! `resolve_runtime_cfg` 运行时装配决策单元测试（ADR-032 / plan 23 步骤 3）。
//!
//! 纯逻辑侧已由 `build_provider_with_model` 覆盖模型覆盖机械替换；
//! 本文件聚焦装配决策各分支，需活体 PostgreSQL（`#[ignore]`，沿用 agentdef.rs 夹具模式）：
//! - 未绑定 → agent_def None；model_override 取 conversation.model
//! - 未绑定且 conversation.model 空 → model_override None（回退全局默认）
//! - 绑定 agent + 非空 model → 覆盖其 model，共享 conversation.model 被忽略
//! - 绑定 agent + 空 model → Err（强约束，不静默回退）
//! - 绑定越权（他租户/他人 owner）agent → 警告降级为未绑定

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::agent::resolve_runtime_cfg;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::models::agent::agent_def;
use crate::shared::models::chat::conversation;
use crate::agent::store::ConversationContext;

const TENANT: i64 = 0;
const USER: i64 = 1;

/// 从 `src/shared/config/config.toml` 加载完整配置。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

/// 插入一条 conversation，返回 conversation_id。
async fn insert_conversation(
    db: &sea_orm::DatabaseConnection,
    agent_id: Option<i64>,
    model: &str,
) -> i64 {
    let res = conversation::ActiveModel {
        tenant_id: Set(TENANT),
        user_id: Set(USER),
        title: Set("测试对话".into()),
        model: Set(model.into()),
        system_prompt: Set(None),
        agent_id: Set(agent_id),
        ..Default::default()
    }
    .insert(db)
    .await
    .expect("插入 conversation 失败");
    res.id
}

/// 插入一个 agent 定义，返回 agent_id。
async fn insert_agent(db: &sea_orm::DatabaseConnection, model: &str, enabled: bool) -> i64 {
    let res = agent_def::ActiveModel {
        tenant_id: Set(TENANT),
        owner_user_id: Set(USER),
        name: Set("运行时装配-agent".into()),
        description: Set("test".into()),
        system_prompt: Set("工作流指令".into()),
        model: Set(model.into()),
        max_turns: Set(10),
        max_cost_usd: Set(1.0),
        enabled: Set(enabled),
        ..Default::default()
    }
    .insert(db)
    .await
    .expect("插入 agent 失败");
    res.id
}

// ════════════════════════════════════════════════════════════════
// 未绑定分支
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行（表需已迁移）"]
async fn 未绑定_model取conversation_model() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");

    let conv_id = insert_conversation(&db, None, "conversation-model").await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let rt = resolve_runtime_cfg(&ctx, 30, 5.0).await.expect("resolver 不应报错");
    assert!(rt.agent_def.is_none(), "未绑定会话 agent_def 应为 None");
    assert_eq!(rt.model_override.as_deref(), Some("conversation-model"));
    assert_eq!(rt.max_turns, 30, "未绑定沿用默认轮次上限");
    assert_eq!(rt.max_cost_usd, 5.0);

    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(conv_id))
        .exec(&db)
        .await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行（表需已迁移）"]
async fn 未绑定_conversation_model为空_覆盖为none() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");

    let conv_id = insert_conversation(&db, None, "").await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let rt = resolve_runtime_cfg(&ctx, 30, 5.0).await.expect("resolver 不应报错");
    assert!(rt.agent_def.is_none());
    assert!(rt.model_override.is_none(), "空 conversation.model 应回退全局默认");

    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(conv_id))
        .exec(&db)
        .await;
}

// ════════════════════════════════════════════════════════════════
// 绑定分支
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行（表需已迁移）"]
async fn 绑定agent_模型优先于会话model() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");

    let agent_id = insert_agent(&db, "agent-model", true).await;
    let conv_id = insert_conversation(&db, Some(agent_id), "conversation-model").await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let rt = resolve_runtime_cfg(&ctx, 30, 5.0).await.expect("resolver 不应报错");
    assert!(rt.agent_def.is_some(), "绑定启用 agent 应解析到定义");
    assert_eq!(rt.model_override.as_deref(), Some("agent-model"), "绑定 agent 优先");
    assert_eq!(rt.max_turns, 10, "绑定 agent 的 max_turns 非 0 覆盖默认");
    assert_eq!(rt.max_cost_usd, 1.0);

    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(conv_id))
        .exec(&db)
        .await;
    let _ = agent_def::Entity::delete_many()
        .filter(agent_def::Column::Id.eq(agent_id))
        .exec(&db)
        .await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行（表需已迁移）"]
async fn 绑定agent_空model报错() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");

    let agent_id = insert_agent(&db, "", true).await;
    let conv_id = insert_conversation(&db, Some(agent_id), "x").await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let res = resolve_runtime_cfg(&ctx, 30, 5.0).await;
    assert!(res.is_err(), "绑定 agent 且 model 为空应报错（不静默回退）");

    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(conv_id))
        .exec(&db)
        .await;
    let _ = agent_def::Entity::delete_many()
        .filter(agent_def::Column::Id.eq(agent_id))
        .exec(&db)
        .await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行（表需已迁移）"]
async fn 绑定越权agent_降级为未绑定() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");

    // 其他用户（USER + 1）拥有的 agent → 归属不符
    let agent_id = agent_def::ActiveModel {
        tenant_id: Set(TENANT),
        owner_user_id: Set(USER + 1),
        name: Set("他人-agent".into()),
        description: Set("test".into()),
        system_prompt: Set("x".into()),
        model: Set("gpt-4o".into()),
        max_turns: Set(0),
        max_cost_usd: Set(0.0),
        enabled: Set(true),
        ..Default::default()
    }
    .insert(&db)
    .await
    .expect("插入 agent 失败")
    .id;

    let conv_id = insert_conversation(&db, Some(agent_id), "conversation-model").await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let rt = resolve_runtime_cfg(&ctx, 30, 5.0).await.expect("越权应降级而非报错");
    assert!(rt.agent_def.is_none(), "越权 agent 应降级为未绑定");
    assert_eq!(rt.model_override.as_deref(), Some("conversation-model"), "降级后按会话 model");

    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(conv_id))
        .exec(&db)
        .await;
    let _ = agent_def::Entity::delete_many()
        .filter(agent_def::Column::Id.eq(agent_id))
        .exec(&db)
        .await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行（表需已迁移）"]
async fn 绑定禁用agent_降级为未绑定() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");

    let agent_id = insert_agent(&db, "gpt-4o", false).await;
    let conv_id = insert_conversation(&db, Some(agent_id), "").await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let rt = resolve_runtime_cfg(&ctx, 30, 5.0).await.expect("禁用 agent 应降级");
    assert!(rt.agent_def.is_none(), "禁用 agent 经 resolve_def 降级为未绑定");

    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(conv_id))
        .exec(&db)
        .await;
    let _ = agent_def::Entity::delete_many()
        .filter(agent_def::Column::Id.eq(agent_id))
        .exec(&db)
        .await;
}