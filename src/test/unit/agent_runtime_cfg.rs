//! `resolve_runtime_cfg` 运行时装配决策单元测试（ADR-032 / ADR-033 / plan 24 步骤 5）。
//!
//! model 已改为 model_id（i64，0 = 未绑定，ADR-033 决策 5/6）；
//! 本文件聚焦装配决策各分支，需活体 PostgreSQL（`#[ignore]`，沿用 agentdef.rs 夹具模式）：
//! - 未绑定 → agent_def None；model_id 取 conversation.model_id
//! - 未绑定且 conversation.model_id 为 0 → model_id None（回退 is_default 兜底）
//! - 绑定 agent + conversation.model_id 显式非 0 → 会话模型优先（覆盖 agent.model_id）
//! - 绑定 agent + conversation 未指定 + agent.model_id 非空 → Some(agent.model_id)
//! - 绑定 agent + conversation 未指定 + agent.model_id 为 0 → Err（强约束，不静默回退）
//! - 绑定异租户 agent → 警告降级为未绑定（同租户任意 owner 均为合法绑定，仅按租户隔离）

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
    model_id: i64,
) -> i64 {
    let res = conversation::ActiveModel {
        tenant_id: Set(TENANT),
        user_id: Set(USER),
        title: Set("测试对话".into()),
        model_id: Set((model_id != 0).then_some(model_id)),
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
async fn insert_agent(db: &sea_orm::DatabaseConnection, model_id: i64, enabled: bool) -> i64 {
    let res = agent_def::ActiveModel {
        tenant_id: Set(TENANT),
        owner_user_id: Set(USER),
        name: Set("运行时装配-agent".into()),
        description: Set("test".into()),
        system_prompt: Set("工作流指令".into()),
        model_id: Set(model_id),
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

    let conv_id = insert_conversation(&db, None, 1001).await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let rt = resolve_runtime_cfg(&ctx, 30, 5.0).await.expect("resolver 不应报错");
    assert!(rt.agent_def.is_none(), "未绑定会话 agent_def 应为 None");
    assert_eq!(rt.model_id, Some(1001), "未绑定按会话 model_id");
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

    let conv_id = insert_conversation(&db, None, 0).await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let rt = resolve_runtime_cfg(&ctx, 30, 5.0).await.expect("resolver 不应报错");
    assert!(rt.agent_def.is_none());
    assert!(rt.model_id.is_none(), "conversation.model_id 为 0 应回退 is_default 兜底");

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
async fn 绑定agent_会话model优先() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");

    let agent_id = insert_agent(&db, 2002, true).await;
    let conv_id = insert_conversation(&db, Some(agent_id), 7777).await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let rt = resolve_runtime_cfg(&ctx, 30, 5.0).await.expect("resolver 不应报错");
    assert!(rt.agent_def.is_some(), "绑定启用 agent 应解析到定义");
    assert_eq!(rt.model_id, Some(7777), "conversation.model_id 显式非 0 应覆盖绑定 agent 的 model_id");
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
async fn 绑定agent_会话未指定_model取agent() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");

    let agent_id = insert_agent(&db, 2002, true).await;
    let conv_id = insert_conversation(&db, Some(agent_id), 0).await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let rt = resolve_runtime_cfg(&ctx, 30, 5.0).await.expect("resolver 不应报错");
    assert!(rt.agent_def.is_some(), "绑定启用 agent 应解析到定义");
    assert_eq!(rt.model_id, Some(2002), "conversation 未指定时回退绑定 agent 的 model_id");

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

    let agent_id = insert_agent(&db, 0, true).await;
    let conv_id = insert_conversation(&db, Some(agent_id), 0).await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let res = resolve_runtime_cfg(&ctx, 30, 5.0).await;
    assert!(res.is_err(), "绑定 agent 且 model_id 为空且 conversation 未指定应报错（不静默回退）");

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
async fn 绑定异租户agent_降级为未绑定() {
    crate::shared::models::base::init_snowflake(1, 1);
    let cfg = load_config();
    let db = connector::connect(&cfg.database).await.expect("数据库连接失败");

    // 其他租户（TENANT + 1）的 agent → 归属（租户）不符，降级为未绑定
    let agent_id = agent_def::ActiveModel {
        tenant_id: Set(TENANT + 1),
        owner_user_id: Set(USER),
        name: Set("他人-agent".into()),
        description: Set("test".into()),
        system_prompt: Set("x".into()),
        model_id: Set(1001),
        max_turns: Set(0),
        max_cost_usd: Set(0.0),
        enabled: Set(true),
        ..Default::default()
    }
    .insert(&db)
    .await
    .expect("插入 agent 失败")
    .id;

    let conv_id = insert_conversation(&db, Some(agent_id), 7777).await;
    let ctx = ConversationContext::new(db.clone(), conv_id).await.expect("ctx 构造失败");

    let rt = resolve_runtime_cfg(&ctx, 30, 5.0).await.expect("异租户应降级而非报错");
    assert!(rt.agent_def.is_none(), "异租户 agent 应降级为未绑定");
    assert_eq!(rt.model_id, Some(7777), "降级后按会话 model_id");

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

    let agent_id = insert_agent(&db, 0, false).await;
    let conv_id = insert_conversation(&db, Some(agent_id), 0).await;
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