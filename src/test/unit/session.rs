//! Session 管理与上下文管理（步骤 4）单元测试。
//!
//! 聚焦纯逻辑：
//! - `Budget`：预算追踪（轮次/成本边界、无限制模式、累加）
//! - `SessionConfig`：默认值合理性
//! - `Session`：创建初始化（产品级 + 纯内存）、消息追加、预算消费、工具上下文构造、workspace 派生

// 测试函数名含英文术语（Budget/Session/turn/cost 等），允许 non_snake_case
#![allow(non_snake_case)]

use std::path::PathBuf;

use crate::agent::session::{Budget, Session, SessionConfig};
use crate::agent::store::CheckpointRestore;
use crate::shared::schema::chat::{ContentBlock, Message, MessageRole};

// ── fixture ──────────────────────────────────────────────

/// 构造测试用的默认配置（覆盖系统提示词，其余用默认值）
fn test_config() -> SessionConfig {
    SessionConfig {
        system_prompt: "你是测试助手".into(),
        workspace_root: PathBuf::from("/tmp/ws-test"),
        max_turns: 5,
        max_cost_usd: 1.0,
        tool_timeout_secs: 10,
        max_context_window: 20,
    }
}

// ════════════════════════════════════════════════════════════════
// Budget
// ════════════════════════════════════════════════════════════════

#[test]
fn Budget_new初始化为零消耗() {
    let budget = Budget::new(10, 5.0);
    assert_eq!(budget.turns, 0);
    assert_eq!(budget.cost_usd, 0.0);
    assert_eq!(budget.max_turns, 10);
    assert_eq!(budget.max_cost_usd, 5.0);
}

#[test]
fn Budget_new时预算未耗尽() {
    let budget = Budget::new(10, 5.0);
    assert!(budget.is_within());
}

#[test]
fn Budget_consume累加轮次和成本() {
    let mut budget = Budget::new(10, 5.0);
    budget.consume(0.5);
    assert_eq!(budget.turns, 1);
    assert_eq!(budget.cost_usd, 0.5);

    budget.consume(1.0);
    assert_eq!(budget.turns, 2);
    assert_eq!(budget.cost_usd, 1.5);
}

#[test]
fn Budget_轮次到达上限时超出预算() {
    let mut budget = Budget::new(3, 100.0);
    assert!(budget.is_within()); // turns=0 < 3
    budget.consume(0.0); // turns=1
    assert!(budget.is_within()); // 1 < 3
    budget.consume(0.0); // turns=2
    assert!(budget.is_within()); // 2 < 3
    budget.consume(0.0); // turns=3
    assert!(!budget.is_within()); // 3 >= 3，超出
}

#[test]
fn Budget_成本到达上限时超出预算() {
    let mut budget = Budget::new(100, 2.0);
    budget.consume(1.5); // cost=1.5 < 2.0
    assert!(budget.is_within());
    budget.consume(0.6); // cost=2.1 >= 2.0
    assert!(!budget.is_within());
}

#[test]
fn Budget_max_turns为零表示无限制() {
    let mut budget = Budget::new(0, 10.0);
    for _ in 0..100 {
        budget.consume(0.0);
    }
    // 100 轮但 max_turns=0，轮次不受限
    // 成本 0.0 < 10.0，仍在预算内
    assert!(budget.is_within());
}

#[test]
fn Budget_max_cost为零表示无限制() {
    let mut budget = Budget::new(2, 0.0);
    budget.consume(1000.0); // cost=1000 但 max_cost=0
    // 成本不受限，但轮次受限
    assert_eq!(budget.turns, 1);
    assert!(budget.is_within()); // turns=1 < max_turns=2, cost 无限制
    budget.consume(1000.0); // turns=2
    assert!(!budget.is_within()); // turns=2 >= max_turns=2
}

#[test]
fn Budget_default全为零() {
    let budget = Budget::default();
    assert_eq!(budget.turns, 0);
    assert_eq!(budget.cost_usd, 0.0);
    assert_eq!(budget.max_turns, 0);
    assert_eq!(budget.max_cost_usd, 0.0);
    // 全为零 = 全部无限制
    assert!(budget.is_within());
}

// ════════════════════════════════════════════════════════════════
// SessionConfig
// ════════════════════════════════════════════════════════════════

#[test]
fn SessionConfig_default值合理() {
    let cfg = SessionConfig::default();
    assert!(!cfg.system_prompt.is_empty());
    assert_eq!(cfg.workspace_root, PathBuf::from("./workspace"));
    assert_eq!(cfg.max_turns, 50);
    assert_eq!(cfg.max_cost_usd, 5.0);
    assert_eq!(cfg.tool_timeout_secs, 30);
    assert_eq!(cfg.max_context_window, 20);
}

// ════════════════════════════════════════════════════════════════
// Session::new（产品级会话）
// ════════════════════════════════════════════════════════════════

#[test]
fn Session_new生成唯一id且非空() {
    let session = Session::new(test_config(), 100, 1, 1);
    assert!(!session.id.is_empty(), "session id 不应为空");
}

#[test]
fn Session_new关联conversation_id() {
    let session = Session::new(test_config(), 100, 1, 1);
    assert_eq!(session.conversation_id, Some(100));
}

#[test]
fn Session_new携带正确的tenant和user() {
    let session = Session::new(test_config(), 100, 42, 99);
    assert_eq!(session.tenant_id, 42);
    assert_eq!(session.user_id, 99);
}

#[test]
fn Session_new初始化对话历史含system消息() {
    let session = Session::new(test_config(), 100, 1, 1);
    // ConversationHistory::new 已含 system 消息
    assert_eq!(session.history.messages.len(), 1);
    assert!(matches!(
        session.history.messages[0].role,
        MessageRole::System
    ));
}

#[test]
fn Session_new从config初始化budget() {
    let cfg = test_config();
    let session = Session::new(cfg.clone(), 100, 1, 1);
    assert_eq!(session.budget.max_turns, cfg.max_turns);
    assert_eq!(session.budget.max_cost_usd, cfg.max_cost_usd);
    assert_eq!(session.budget.turns, 0);
    assert_eq!(session.budget.cost_usd, 0.0);
}

#[test]
fn Session_new派生隔离workspace路径() {
    let cfg = test_config();
    let session = Session::new(cfg.clone(), 123456, 1, 1);
    assert_eq!(
        session.workspace,
        cfg.workspace_root.join("conv-123456")
    );
}

#[test]
fn Session_append追加消息到历史() {
    let mut session = Session::new(test_config(), 100, 1, 1);
    let initial_len = session.history.messages.len();
    session.append(Message::user("你好"));
    assert_eq!(session.history.messages.len(), initial_len + 1);
    assert!(matches!(
        session.history.messages[initial_len].role,
        MessageRole::User
    ));
}

#[test]
fn Session_consume_turn累加预算() {
    let mut session = Session::new(test_config(), 100, 1, 1);
    session.consume_turn(0.3);
    assert_eq!(session.budget.turns, 1);
    assert_eq!(session.budget.cost_usd, 0.3);

    session.consume_turn(0.2);
    assert_eq!(session.budget.turns, 2);
    assert_eq!(session.budget.cost_usd, 0.5);
}

#[test]
fn Session_is_budget_exhausted初始为false() {
    let session = Session::new(test_config(), 100, 1, 1);
    assert!(!session.is_budget_exhausted());
}

#[test]
fn Session_is_budget_exhausted轮次耗尽时为true() {
    let mut session = Session::new(
        SessionConfig {
            max_turns: 2,
            max_cost_usd: 100.0,
            ..test_config()
        },
        100,
        1,
        1,
    );
    session.consume_turn(0.0);
    assert!(!session.is_budget_exhausted()); // turns=1 < 2
    session.consume_turn(0.0);
    assert!(session.is_budget_exhausted()); // turns=2 >= 2
}

#[test]
fn Session_is_budget_exhausted成本耗尽时为true() {
    let mut session = Session::new(
        SessionConfig {
            max_turns: 100,
            max_cost_usd: 1.0,
            ..test_config()
        },
        100,
        1,
        1,
    );
    session.consume_turn(1.5); // cost=1.5 >= 1.0
    assert!(session.is_budget_exhausted());
}

#[test]
fn Session_tool_context携带正确的身份和workspace() {
    let cfg = test_config();
    let session = Session::new(cfg.clone(), 100, 42, 99);
    let ctx = session.tool_context();
    assert_eq!(ctx.session_id, session.id);
    assert_eq!(ctx.conversation_id, Some(100));
    assert_eq!(ctx.tenant_id, 42);
    assert_eq!(ctx.user_id, 99);
    assert_eq!(ctx.workspace, cfg.workspace_root.join("conv-100"));
    assert_eq!(ctx.turn, 0); // 初始 turn=0
}

#[test]
fn Session_tool_context的turn随消费更新() {
    let mut session = Session::new(test_config(), 100, 1, 1);
    session.consume_turn(0.1);
    let ctx = session.tool_context();
    assert_eq!(ctx.turn, 1);
    session.consume_turn(0.1);
    let ctx = session.tool_context();
    assert_eq!(ctx.turn, 2);
}

// ════════════════════════════════════════════════════════════════
// Session::new_in_memory（纯内存会话）
// ════════════════════════════════════════════════════════════════

#[test]
fn Session_new_in_memory生成唯一id且非空() {
    let session = Session::new_in_memory(test_config(), 1, 1);
    assert!(!session.id.is_empty());
}

#[test]
fn Session_new_in_memory的conversation_id为None() {
    let session = Session::new_in_memory(test_config(), 1, 1);
    assert!(session.conversation_id.is_none());
}

#[test]
fn Session_new_in_memory携带正确的tenant和user() {
    let session = Session::new_in_memory(test_config(), 42, 99);
    assert_eq!(session.tenant_id, 42);
    assert_eq!(session.user_id, 99);
}

#[test]
fn Session_new_in_memory初始化对话历史含system消息() {
    let session = Session::new_in_memory(test_config(), 1, 1);
    assert_eq!(session.history.messages.len(), 1);
    assert!(matches!(
        session.history.messages[0].role,
        MessageRole::System
    ));
}

#[test]
fn Session_new_in_memory从config初始化budget() {
    let cfg = test_config();
    let session = Session::new_in_memory(cfg.clone(), 1, 1);
    assert_eq!(session.budget.max_turns, cfg.max_turns);
    assert_eq!(session.budget.max_cost_usd, cfg.max_cost_usd);
}

#[test]
fn Session_new_in_memory的workspace含tmp前缀() {
    let cfg = test_config();
    let session = Session::new_in_memory(cfg.clone(), 1, 1);
    // workspace 应为 {workspace_root}/tmp-{session_id}/
    let workspace_str = session.workspace.to_string_lossy();
    assert!(
        workspace_str.contains("tmp-"),
        "纯内存 workspace 应含 tmp- 前缀: {workspace_str}"
    );
    assert!(
        workspace_str.starts_with(cfg.workspace_root.to_str().unwrap()),
        "纯内存 workspace 应在 workspace_root 下: {workspace_str}"
    );
}

#[test]
fn Session_new_in_memory的tool_context无conversation_id() {
    let session = Session::new_in_memory(test_config(), 42, 99);
    let ctx = session.tool_context();
    assert!(ctx.conversation_id.is_none());
    assert_eq!(ctx.tenant_id, 42);
    assert_eq!(ctx.user_id, 99);
}

// ════════════════════════════════════════════════════════════════
// Message::with_turn + turn 字段
// ════════════════════════════════════════════════════════════════

#[test]
fn Message构造函数turn默认为None() {
    let msg = Message::user("你好");
    assert!(msg.turn.is_none());

    let msg = Message::system("提示");
    assert!(msg.turn.is_none());

    let msg = Message::assistant_text("回答");
    assert!(msg.turn.is_none());
}

#[test]
fn Message_with_turn设置轮次() {
    let msg = Message::user("你好").with_turn(3);
    assert_eq!(msg.turn, Some(3));
    // role 和 content 不受影响
    assert!(matches!(msg.role, MessageRole::User));
}

#[test]
fn Message_with_turn链式调用() {
    let msg = Message::assistant_text("回答").with_turn(5);
    assert_eq!(msg.turn, Some(5));
    assert!(matches!(msg.role, MessageRole::Assistant));
}

// ════════════════════════════════════════════════════════════════
// Session::set_system_prompt
// ════════════════════════════════════════════════════════════════

#[test]
fn set_system_prompt首条为system时原地替换() {
    let mut session = Session::new(test_config(), 100, 1, 1);
    assert_eq!(session.history.messages.len(), 1);
    assert!(matches!(session.history.messages[0].role, MessageRole::System));

    session.set_system_prompt("新的系统提示");
    assert_eq!(session.history.messages.len(), 1);
    assert!(matches!(session.history.messages[0].role, MessageRole::System));
    if let ContentBlock::Text { text } = &session.history.messages[0].content[0] {
        assert_eq!(text, "新的系统提示");
    } else {
        panic!("应为 Text block");
    }
}

#[test]
fn set_system_prompt首条非system时插入新system() {
    // 构造不含 system 消息的历史
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    // 手动清空历史（去掉构造函数自动加的 system 消息）
    session.history.messages.clear();
    session.history.append(Message::user("第一条用户消息"));

    session.set_system_prompt("注入的系统提示");

    assert_eq!(session.history.messages.len(), 2);
    // 首条应为新注入的 system
    assert!(matches!(session.history.messages[0].role, MessageRole::System));
    // 原用户消息在 index 1
    assert!(matches!(session.history.messages[1].role, MessageRole::User));
}

// ════════════════════════════════════════════════════════════════
// Session::last_user_message
// ════════════════════════════════════════════════════════════════

#[test]
fn last_user_message返回最近一条用户消息文本() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    session.history.messages.clear();
    session.append(Message::user("第一个问题"));
    session.append(Message::assistant_text("回答1"));
    session.append(Message::user("第二个问题"));

    let text = session.last_user_message();
    assert_eq!(text, "第二个问题");
}

#[test]
fn last_user_message无用户消息时返回空字符串() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    session.history.messages.clear();
    session.append(Message::system("系统提示"));

    let text = session.last_user_message();
    assert_eq!(text, "");
}

#[test]
fn last_user_message历史为空时返回空字符串() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    session.history.messages.clear();

    let text = session.last_user_message();
    assert_eq!(text, "");
}

// ════════════════════════════════════════════════════════════════
// Session::enforce_window
// ════════════════════════════════════════════════════════════════

/// 构造带 turn 标记的测试历史（不含 system 消息）
fn build_history_with_turns(turns: &[(i32, &str)]) -> Vec<Message> {
    turns
        .iter()
        .map(|(t, text)| Message::user(*text).with_turn(*t))
        .collect()
}

#[test]
fn enforce_window历史为空时不变() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    session.history.messages.clear();

    session.enforce_window(3);
    assert!(session.history.messages.is_empty());
}

#[test]
fn enforce_window消息数小于窗口时不裁剪() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    session.history.messages.clear();
    session.history.messages = build_history_with_turns(&[
        (1, "m1"),
        (2, "m2"),
    ]);

    session.enforce_window(5);
    // 只有 2 个 turn，不裁剪
    assert_eq!(session.history.messages.len(), 2);
}

#[test]
fn enforce_window按distinct_turn裁剪() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    session.history.messages.clear();
    // turn 1~5，共 5 个 distinct turn，窗口=3，应保留 turn 3/4/5
    session.history.messages = build_history_with_turns(&[
        (1, "t1-msg"),
        (2, "t2-msg"),
        (3, "t3-msg"),
        (4, "t4-msg"),
        (5, "t5-msg"),
    ]);

    session.enforce_window(3);

    assert_eq!(session.history.messages.len(), 3);
    assert_eq!(session.history.messages[0].turn, Some(3));
    assert_eq!(session.history.messages[1].turn, Some(4));
    assert_eq!(session.history.messages[2].turn, Some(5));
}

#[test]
fn enforce_window同一turn内多条消息全部保留() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    session.history.messages.clear();
    // turn 1 有 2 条，turn 2 有 1 条，turn 3 有 2 条
    session.history.messages = vec![
        Message::user("t1-1").with_turn(1),
        Message::assistant_text("t1-2").with_turn(1),
        Message::user("t2-1").with_turn(2),
        Message::user("t3-1").with_turn(3),
        Message::assistant_text("t3-2").with_turn(3),
    ];

    // 窗口=2，保留 turn 2 和 turn 3，共 1+2=3 条
    session.enforce_window(2);

    assert_eq!(session.history.messages.len(), 3);
    assert_eq!(session.history.messages[0].turn, Some(2));
    assert_eq!(session.history.messages[1].turn, Some(3));
    assert_eq!(session.history.messages[2].turn, Some(3));
}

#[test]
fn enforce_window保留首条system消息() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    session.history.messages.clear();
    // system + turn 1~5，窗口=2，应保留 system + turn 4/5
    let mut msgs = vec![Message::system("系统提示")];
    msgs.extend(build_history_with_turns(&[
        (1, "t1"),
        (2, "t2"),
        (3, "t3"),
        (4, "t4"),
        (5, "t5"),
    ]));
    session.history.messages = msgs;

    session.enforce_window(2);

    // system + 2 条 (turn 4/5) = 3 条
    assert_eq!(session.history.messages.len(), 3);
    assert!(matches!(session.history.messages[0].role, MessageRole::System));
    assert_eq!(session.history.messages[1].turn, Some(4));
    assert_eq!(session.history.messages[2].turn, Some(5));
}

#[test]
fn enforce_window没有system消息时不额外保留() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    session.history.messages.clear();
    session.history.messages = build_history_with_turns(&[
        (1, "t1"),
        (2, "t2"),
        (3, "t3"),
    ]);

    session.enforce_window(1);

    // 仅保留最近 1 个 turn
    assert_eq!(session.history.messages.len(), 1);
    assert_eq!(session.history.messages[0].turn, Some(3));
}

// ════════════════════════════════════════════════════════════════
// Session::load_from_db（需活体 DB，标记 ignore）
// ════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "需要活体数据库连接，手动执行：cargo test -- --ignored"]
async fn load_from_db基本流程验证() {
    use crate::shared::config::loader::DatabaseConfig;

    // 此测试需要可用的数据库连接
    // 手动执行前需确保 test DB 中已有 conversation 和消息数据
    let db_cfg = DatabaseConfig {
        driver: "postgres".into(),
        host: "localhost".into(),
        port: 5432,
        username: "mas".into(),
        password: "mas".into(),
        db: "mas_test".into(),
        max_connections: 2,
    };
    let db = crate::shared::db::connector::connect(&db_cfg).await;
    // 如果连接失败，测试直接 panic（符合 #[ignore] 的手动执行预期）
    let db = db.expect("需要可用的 test DB");

    let config = SessionConfig {
        system_prompt: "测试".into(),
        workspace_root: PathBuf::from("/tmp/ws"),
        max_turns: 10,
        max_cost_usd: 1.0,
        tool_timeout_secs: 30,
        max_context_window: 5,
    };

    let session = Session::load_from_db(config, 1, 1, 1, &db).await;
    // 没有数据时不应 panic，返回 Ok
    assert!(session.is_ok());
}

// ════════════════════════════════════════════════════════════════
// Session::restore_from_snapshot（演进重构步骤 3：checkpoint 恢复）
// ════════════════════════════════════════════════════════════════

#[test]
fn restore_from_snapshot恢复预算与消息窗口() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    // 预置一条旧消息（恢复时应被替换为快照消息）
    session.append(Message::user("旧消息").with_turn(1));

    let restore = CheckpointRestore {
        status: "completed".into(),
        turn: 3,
        cost_usd: 0.05,
        state: None,
        messages: vec![Message::assistant_text("恢复的消息")],
    };
    session.restore_from_snapshot(restore);

    // Budget 恢复执行现场
    assert_eq!(session.budget.turns, 3);
    assert_eq!(session.budget.cost_usd, 0.05);
    // 快照记录
    assert!(session.restored.is_some());
    // history = 原 system + 快照消息（旧 user 消息被替换）
    assert_eq!(session.history.messages.len(), 2);
    assert!(matches!(session.history.messages[0].role, MessageRole::System));
    assert!(matches!(session.history.messages[1].role, MessageRole::Assistant));
}

#[test]
fn restore_from_snapshot无system时仍保留快照消息() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    // 手动清空历史（无 system 消息的极端场景）
    session.history.messages.clear();

    let restore = CheckpointRestore {
        status: "running".into(),
        turn: 1,
        cost_usd: 0.01,
        state: None,
        messages: vec![Message::user("恢复的消息")],
    };
    session.restore_from_snapshot(restore);

    // 无 system 可保留 → 仅快照消息
    assert_eq!(session.history.messages.len(), 1);
    assert!(matches!(session.history.messages[0].role, MessageRole::User));
}

// ════════════════════════════════════════════════════════════════
// Session::restore_from_snapshot（演进重构步骤 5：挂起状态恢复）
// ════════════════════════════════════════════════════════════════

#[test]
fn restore_from_snapshot_waiting时恢复run_status与挂起清单() {
    use crate::agent::session::{RunStatus, SuspendedCall};

    let mut session = Session::new_in_memory(test_config(), 1, 1);
    let restore = CheckpointRestore {
        status: "waiting".into(),
        turn: 2,
        cost_usd: 0.02,
        state: Some(serde_json::json!({
            "suspended_calls": [
                {
                    "tool_use_id": "call_ask",
                    "tool_name": "ask_user",
                    "args": {"question": "请提供用户名"}
                }
            ]
        })),
        messages: vec![Message::assistant_text("等待决策")],
    };
    session.restore_from_snapshot(restore);

    // run 状态进入 Waiting，挂起清单从快照 state 恢复
    assert_eq!(session.run_status, RunStatus::Waiting);
    assert_eq!(session.suspended_calls.len(), 1);
    let call = &session.suspended_calls[0];
    assert_eq!(call.tool_use_id, "call_ask");
    assert_eq!(call.tool_name, "ask_user");
    assert!(matches!(call.args, serde_json::Value::Object(_)));
}

#[test]
fn restore_from_snapshot_waiting但state无挂起时清单为空() {
    use crate::agent::session::RunStatus;

    let mut session = Session::new_in_memory(test_config(), 1, 1);
    let restore = CheckpointRestore {
        status: "waiting".into(),
        turn: 1,
        cost_usd: 0.01,
        state: Some(serde_json::json!({"other": 1})),
        messages: vec![],
    };
    session.restore_from_snapshot(restore);

    assert_eq!(session.run_status, RunStatus::Waiting);
    assert!(session.suspended_calls.is_empty());
}

#[test]
fn restore_from_snapshot终态映射为Done() {
    use crate::agent::session::RunStatus;

    let mut session = Session::new_in_memory(test_config(), 1, 1);
    let restore = CheckpointRestore {
        status: "completed".into(),
        turn: 3,
        cost_usd: 0.05,
        state: None,
        messages: vec![],
    };
    session.restore_from_snapshot(restore);

    assert_eq!(session.run_status, RunStatus::Done);
}

#[test]
fn restore_from_snapshot运行中状态映射为Running() {
    use crate::agent::session::RunStatus;

    let mut session = Session::new_in_memory(test_config(), 1, 1);
    let restore = CheckpointRestore {
        status: "running".into(),
        turn: 1,
        cost_usd: 0.01,
        state: None,
        messages: vec![],
    };
    session.restore_from_snapshot(restore);

    assert_eq!(session.run_status, RunStatus::Running);
    assert!(session.suspended_calls.is_empty());
}
