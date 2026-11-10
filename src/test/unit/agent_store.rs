//! `agent::store` 模块测试——ConversationContext 内部工具函数。
//!
//! 聚焦纯逻辑函数：`role_to_string` / `truncate_str` / `truncate_json`。
//! ConversationContext 的异步方法依赖 DB 连接，属于活体资源测试，不在本文件覆盖。

use crate::agent::store::{role_to_string, truncate_json, truncate_str, usage_cost_cny};
use crate::shared::schema::chat::{ConversationArtifact, MessageRole};

// ── role_to_string ──

#[test]
fn role_to_string_四种角色映射正确() {
    assert_eq!(role_to_string(&MessageRole::System), "system");
    assert_eq!(role_to_string(&MessageRole::User), "user");
    assert_eq!(role_to_string(&MessageRole::Assistant), "assistant");
    assert_eq!(role_to_string(&MessageRole::Tool), "tool");
}

// ── truncate_str ──

#[test]
fn truncate_str_短于限制时原样返回() {
    assert_eq!(truncate_str("hello", 100), "hello");
}

#[test]
fn truncate_str_恰好等于限制时原样返回() {
    assert_eq!(truncate_str("hello", 5), "hello");
}

#[test]
fn truncate_str_超长时截断并追加标记() {
    let result = truncate_str("hello world", 5);
    assert_eq!(result, "hello...(truncated)");
}

#[test]
fn truncate_str_不在字符边界时回退到安全边界() {
    // "你好" 是 6 字节，每个汉字 3 字节
    // 在 4 字节处截断会落在汉字中间，需回退到 3 字节边界
    let result = truncate_str("你好世界", 4);
    assert_eq!(result, "你...(truncated)");
}

// ── truncate_json ──

#[test]
fn truncate_json_短于限制时原样返回() {
    let v = serde_json::json!({"key": "value"});
    let result = truncate_json(&v, 1024);
    assert_eq!(result, v);
}

#[test]
fn truncate_json_超长时转为截断字符串() {
    let v = serde_json::json!({"data": "a very long string".repeat(500)});
    let result = truncate_json(&v, 100);
    assert!(result.is_string());
    let s = result.as_str().unwrap();
    assert!(s.ends_with("...(truncated)"));
    assert!(s.len() <= 100 + "...(truncated)".len());
}

// ════════════════════════════════════════════════════════════════
// ADR-006：checkpoint 落盘 (batch, turn) 坐标（活体 PostgreSQL，#[ignore]）
// ════════════════════════════════════════════════════════════════

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::agent::store::{CheckpointDelta, ConversationContext, ToolExecRecord};
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::models::agent::{run_snapshot, tool_execution};
use crate::shared::models::chat::{conversation, message};
use crate::shared::schema::chat::Message;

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
        tenant_id: Set(0),
        user_id: Set(1),
        title: Set("batch 计数冒烟-临时会话".into()),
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

/// 构造带 batch 坐标的 checkpoint 载荷（batch=2、turn=0）。
fn batch_delta() -> CheckpointDelta {
    CheckpointDelta {
        messages: vec![(
            Message::user("你好").with_coord(2, 0),
            Some(2),
            Some(0),
        )],
        tool_executions: vec![ToolExecRecord {
            batch: 2,
            turn: 0,
            tool_name: "web_search".into(),
            tool_use_id: Some("call_1".into()),
            args: serde_json::json!({"query": "test"}),
            result_summary: "ok".into(),
            is_error: false,
            denied_by_hook: None,
            duration_ms: 12,
        }],
        artifacts: Vec::new(),
        status: "running",
        batch: 2,
        turn: 0,
        total_turns: 5,
        cost_cny: 0.03,
        state: None,
        summary: None,
    }
}

/// 清理测试数据（按会话 ID 硬删）。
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
async fn checkpoint_消息与审计写batch列() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;
    let ctx = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");

    ctx.checkpoint(&batch_delta())
        .await
        .expect("checkpoint 失败");

    // 消息行 batch 列 = delta 元组的 batch
    let msgs = message::Entity::find()
        .filter(message::Column::ConversationId.eq(conv_id))
        .all(&db)
        .await
        .expect("查询消息失败");
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].batch, Some(2), "消息 batch 列应落盘");
    assert_eq!(msgs[0].turn, Some(0));

    // 工具审计行 batch 列 = exec.batch
    let audits = tool_execution::Entity::find()
        .filter(tool_execution::Column::ConversationId.eq(conv_id))
        .all(&db)
        .await
        .expect("查询工具审计失败");
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].batch, 2, "审计 batch 列应落盘");

    cleanup(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn checkpoint_快照与conversation写batch与total_turns() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;
    let ctx = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");

    ctx.checkpoint(&batch_delta())
        .await
        .expect("checkpoint 失败");

    // 快照行：batch / turn / total_turns 与 delta 一致
    let snap = run_snapshot::Entity::find()
        .filter(run_snapshot::Column::ConversationId.eq(conv_id))
        .filter(run_snapshot::Column::DeletedAt.is_null())
        .one(&db)
        .await
        .expect("查询快照失败")
        .expect("应有 run 快照");
    assert_eq!(snap.batch, 2, "快照 batch 列应落盘");
    assert_eq!(snap.turn, 0);
    assert_eq!(snap.total_turns, 5, "快照 total_turns 应落盘");

    // conversation.total_turns 始终写会话级累计值
    let conv = conversation::Entity::find_by_id(conv_id)
        .one(&db)
        .await
        .expect("查询会话失败")
        .expect("会话应存在");
    assert_eq!(conv.total_turns, 5, "conversation.total_turns 应为累计值");
    assert_eq!(conv.status, "running");

    cleanup(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn load_checkpoint_恢复batch与total_turns() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;
    let ctx = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");

    ctx.checkpoint(&batch_delta())
        .await
        .expect("checkpoint 失败");

    let restore = ctx
        .load_checkpoint(20)
        .await
        .expect("load_checkpoint 失败");
    assert_eq!(restore.batch, 2, "恢复 batch 应与快照一致");
    assert_eq!(restore.turn, 0);
    assert_eq!(restore.total_turns, 5, "恢复 total_turns 应与快照一致");
    assert!(
        restore.messages.iter().any(|m| m.batch == Some(2)),
        "恢复消息窗口应带 batch 坐标"
    );

    cleanup(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn load_checkpoint_旧快照batch0归一为1() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;
    let ctx = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");

    // 手工写入旧格式快照（batch = 0），模拟升级前存量数据
    let snap = run_snapshot::ActiveModel {
        tenant_id: Set(0),
        conversation_id: Set(conv_id),
        status: Set("running".into()),
        batch: Set(0),
        turn: Set(2),
        total_turns: Set(3),
        cost_cny: Set(0.01),
        state: Set(None),
        ..Default::default()
    };
    run_snapshot::ActiveModel::insert(snap, &db)
        .await
        .expect("插入旧快照失败");

    let restore = ctx
        .load_checkpoint(20)
        .await
        .expect("load_checkpoint 失败");
    assert_eq!(restore.batch, 1, "旧快照 batch=0 应归一为 1（旧数据视为 batch 1）");
    assert_eq!(restore.turn, 2);
    assert_eq!(restore.total_turns, 3);

    cleanup(&db, conv_id).await;
}

// ════════════════════════════════════════════════════════════════
// ADR-028：checkpoint artifact_paths 同事务追加（活体 PostgreSQL，#[ignore]）
// ════════════════════════════════════════════════════════════════

/// 构造带 artifacts 的 checkpoint 载荷（path → { path, suffix:"", size:"" }）
fn artifact_delta(paths: Vec<&str>) -> CheckpointDelta {
    CheckpointDelta {
        messages: Vec::new(),
        tool_executions: Vec::new(),
        artifacts: paths
            .into_iter()
            .map(|p| ConversationArtifact {
                path: p.into(),
                ..Default::default()
            })
            .collect(),
        status: "running",
        batch: 1,
        turn: 0,
        total_turns: 1,
        cost_cny: 0.0,
        state: None,
        summary: None,
    }
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn checkpoint追加artifacts() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;
    let ctx = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");

    // 第一次 checkpoint：追加 a.json
    ctx.checkpoint(&artifact_delta(vec!["a.json"]))
        .await
        .expect("checkpoint 失败");
    let conv = conversation::Entity::find_by_id(conv_id)
        .one(&db)
        .await
        .expect("查询会话失败")
        .expect("会话应存在");
    let arts: Vec<ConversationArtifact> = serde_json::from_value(conv.artifacts).unwrap();
    assert_eq!(
        arts,
        vec![ConversationArtifact {
            path: "a.json".into(),
            ..Default::default()
        }]
    );

    // 第二次 checkpoint：追加 b.html（追加不去重，顺序 = 执行顺序）
    ctx.checkpoint(&artifact_delta(vec!["b.html"]))
        .await
        .expect("checkpoint 失败");
    let conv = conversation::Entity::find_by_id(conv_id)
        .one(&db)
        .await
        .expect("查询会话失败")
        .expect("会话应存在");
    let arts: Vec<ConversationArtifact> = serde_json::from_value(conv.artifacts).unwrap();
    assert_eq!(
        arts,
        vec![
            ConversationArtifact { path: "a.json".into(), ..Default::default() },
            ConversationArtifact { path: "b.html".into(), ..Default::default() },
        ],
        "artifacts 应顺序追加不去重"
    );

    cleanup(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn checkpoint空paths不改变列() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;
    let ctx = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");

    // 空 artifact_paths → 列保持空数组（不触发追加逻辑）
    ctx.checkpoint(&artifact_delta(vec![]))
        .await
        .expect("checkpoint 失败");
    let conv = conversation::Entity::find_by_id(conv_id)
        .one(&db)
        .await
        .expect("查询会话失败")
        .expect("会话应存在");
    let arts: Vec<ConversationArtifact> = serde_json::from_value(conv.artifacts).unwrap();
    assert!(arts.is_empty(), "空 artifacts 不应改变列");

    cleanup(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn load_recent_messages_同毫秒tool结果按id决胜保证assistant在前() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;
    let ctx = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");

    // 构造同 batch(1)/turn(0)/created_at 的 (assistant, tool) 对：
    // assistant 先 insert（id 更小），tool 结果后 insert（id 更大）。
    // 若排序缺少 id 决胜键，DB 按 created_at 只读一行时物理序不确定，tool 可能被读在 assistant 前；
    // 修复后必须严格 assistant 在前。
    let assistant_content = serde_json::json!([{
        "type": "tool_use", "id": "call_1", "name": "web_search", "input": {"query": "x"}
    }]);
    let tool_content = serde_json::json!([{
        "type": "tool_result", "content": "result", "is_error": false, "tool_use_id": "call_1"
    }]);

    let now = crate::shared::models::base::now_millis();
    // 直接 ActiveModel 写入，显式控制 created_at 相同；insert 时 id 仍按雪花递增
    message::ActiveModel {
        tenant_id: Set(0),
        conversation_id: Set(conv_id),
        role: Set("assistant".into()),
        content: Set(assistant_content),
        token_count: Set(None),
        batch: Set(Some(1)),
        turn: Set(Some(0)),
        created_at: Set(now),
        ..Default::default()
    }
    .insert(&db)
    .await
    .expect("插入 assistant 消息失败");
    message::ActiveModel {
        tenant_id: Set(0),
        conversation_id: Set(conv_id),
        role: Set("tool".into()),
        content: Set(tool_content),
        token_count: Set(None),
        batch: Set(Some(1)),
        turn: Set(Some(0)),
        created_at: Set(now),
        ..Default::default()
    }
    .insert(&db)
    .await
    .expect("插入 tool 消息失败");

    let messages = crate::agent::store::load_recent_messages(&db, conv_id, 10, None)
        .await
        .expect("load_recent_messages 失败");
    // 过滤掉系统/用户消息后，同 (batch,turn) 内应是 assistant 在前、tool 在后
    let pair: Vec<&Message> = messages.iter().filter(|m| m.batch == Some(1)).collect();
    assert_eq!(pair.len(), 2, "应恢复出 assistant 与 tool 两条消息");
    assert!(
        matches!(pair[0].role, MessageRole::Assistant),
        "同毫秒下 assistant 应排在 tool 之前（id 决胜）"
    );
    assert!(
        matches!(pair[1].role, MessageRole::Tool),
        "tool 结果应紧随对应 assistant 之后"
    );

    cleanup(&db, conv_id).await;
}

/// 直接写一条消息（显式控制坐标与 created_at，供分界排序回归用）
async fn insert_msg(
    db: &sea_orm::DatabaseConnection,
    conv_id: i64,
    role: &str,
    content: serde_json::Value,
    batch: Option<i32>,
    turn: Option<i32>,
    created_at: i64,
) {
    message::ActiveModel {
        tenant_id: Set(0),
        conversation_id: Set(conv_id),
        role: Set(role.into()),
        content: Set(content),
        token_count: Set(None),
        batch: Set(batch),
        turn: Set(turn),
        created_at: Set(created_at),
        ..Default::default()
    }
    .insert(db)
    .await
    .expect("插入测试消息失败");
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn load_recent_messages_分界cutoff排除摘要点前整轮且保留摘要点() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;

    let now = crate::shared::models::base::now_millis();
    // 摘要点前一轮 (1,0)：同毫秒 (assistant, tool) 对，不应被恢复（整轮收口在分界前）
    let tool_use = serde_json::json!([{
        "type": "tool_use", "id": "call_old", "name": "web_search", "input": {"query": "old"}
    }]);
    let tool_res = serde_json::json!([{
        "type": "tool_result", "content": "old", "is_error": false, "tool_use_id": "call_old"
    }]);
    insert_msg(&db, conv_id, "assistant", tool_use, Some(1), Some(0), now).await;
    insert_msg(&db, conv_id, "tool", tool_res, Some(1), Some(0), now).await;

    // 摘要点轮 (1,5) 本身：分界按 turn >= st 重放
    let p5 = serde_json::json!([{ "type": "text", "text": "摘要点轮文本" }]);
    insert_msg(&db, conv_id, "assistant", p5, Some(1), Some(5), now + 1).await;

    // 摘要点后 batch 2：用户消息（batch 有值、turn=None）+ assistant
    let u2 = serde_json::json!([{ "type": "text", "text": "后续用户输入" }]);
    let a2 = serde_json::json!([{ "type": "text", "text": "后续回答" }]);
    insert_msg(&db, conv_id, "user", u2, Some(2), None, now + 2).await;
    insert_msg(&db, conv_id, "assistant", a2, Some(2), Some(0), now + 3).await;

    // 分界 (1,5)：batch > 1 或 (batch == 1 && turn >= 5)
    let messages = crate::agent::store::load_recent_messages(&db, conv_id, 10, Some((1, 5)))
        .await
        .expect("load_recent_messages 失败");

    // 摘要点前整轮 (1,0) 被排除（含其同毫秒 assistant/tool 对）
    assert!(
        messages.iter().all(|m| !(m.batch == Some(1) && m.turn == Some(0))),
        "摘要点前整轮 (1,0) 不应被恢复"
    );
    // 摘要点轮 (1,5) 本身重放（turn >= st）
    assert!(
        messages.iter().any(|m| m.batch == Some(1) && m.turn == Some(5)),
        "摘要点轮 (1,5) 应被重放"
    );
    // 摘要点后 batch 2 的用户与 assistant 均保留，且时间正序（user 在 assistant 前）
    let b2: Vec<&Message> = messages.iter().filter(|m| m.batch == Some(2)).collect();
    assert_eq!(b2.len(), 2, "batch 2 应恢复出用户与 assistant 两条");
    assert!(matches!(b2[0].role, MessageRole::User), "batch 2 时间正序 user 在前");
    assert!(matches!(b2[1].role, MessageRole::Assistant), "batch 2 assistant 在后");

    cleanup(&db, conv_id).await;
}

// ── usage_cost_cny（ADR-063 计费拍照）──

#[test]
fn usage_cost_cny_按快照单价计算() {
    // 1M 输入 × 2 元/M + 0.5M 输出 × 8 元/M = 2 + 4 = 6 元
    let cost = usage_cost_cny(1_000_000, 500_000, 2.0, 8.0);
    assert!((cost - 6.0).abs() < 1e-9, "cost = {cost}");
}

#[test]
fn usage_cost_cny_不足百万按比例() {
    // 1k × 0.14 元/M + 2k × 0.28 元/M
    let cost = usage_cost_cny(1_000, 2_000, 0.14, 0.28);
    assert!((cost - (0.14 * 0.001 + 0.28 * 0.002)).abs() < 1e-12, "cost = {cost}");
}

#[test]
fn usage_cost_cny_未定价为零() {
    assert_eq!(usage_cost_cny(1_000_000, 1_000_000, 0.0, 0.0), 0.0);
}

#[test]
fn usage_cost_cny_四舍五入到4位小数() {
    // ADR-063 精度口径：人民币成本四舍五入到 4 位小数
    // 1k × 0.075 元/M = 0.000075 → 四舍五入 0.0001
    let up = usage_cost_cny(1_000, 0, 0.075, 0.0);
    assert_eq!(up, 0.0001, "cost = {up}");
    // 1k × 0.04 元/M = 0.00004 → 舍去为 0.0
    let down = usage_cost_cny(1_000, 0, 0.04, 0.0);
    assert_eq!(down, 0.0, "cost = {down}");
}
