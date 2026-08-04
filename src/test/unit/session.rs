//! Session 管理与上下文管理（步骤 4）单元测试。
//!
//! 聚焦纯逻辑：
//! - `Budget`：预算追踪（轮次/成本边界、无限制模式、累加）
//! - `SessionConfig`：默认值合理性
//! - `Session`：创建初始化、消息追加、预算消费、工具上下文构造

// 测试函数名含英文术语（Budget/Session/turn/cost 等），允许 non_snake_case
#![allow(non_snake_case)]

use std::path::PathBuf;

use crate::agent::session::{Budget, Session, SessionConfig};
use crate::shared::schema::chat::{Message, MessageRole};

// ── fixture ──────────────────────────────────────────────

/// 构造测试用的默认配置（覆盖系统提示词，其余用默认值）
fn test_config() -> SessionConfig {
    SessionConfig {
        system_prompt: "你是测试助手".into(),
        workspace: PathBuf::from("/tmp/ws-test"),
        max_turns: 5,
        max_cost_usd: 1.0,
        tool_timeout_secs: 10,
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
    assert_eq!(cfg.workspace, PathBuf::from("./workspace"));
    assert_eq!(cfg.max_turns, 50);
    assert_eq!(cfg.max_cost_usd, 5.0);
    assert_eq!(cfg.tool_timeout_secs, 30);
}

// ════════════════════════════════════════════════════════════════
// Session
// ════════════════════════════════════════════════════════════════

#[test]
fn Session_new生成唯一id且非空() {
    let session = Session::new(test_config());
    assert!(!session.id.is_empty(), "session id 不应为空");
}

#[test]
fn Session_new初始化对话历史含system消息() {
    let session = Session::new(test_config());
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
    let session = Session::new(cfg.clone());
    assert_eq!(session.budget.max_turns, cfg.max_turns);
    assert_eq!(session.budget.max_cost_usd, cfg.max_cost_usd);
    assert_eq!(session.budget.turns, 0);
    assert_eq!(session.budget.cost_usd, 0.0);
}

#[test]
fn Session_append追加消息到历史() {
    let mut session = Session::new(test_config());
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
    let mut session = Session::new(test_config());
    session.consume_turn(0.3);
    assert_eq!(session.budget.turns, 1);
    assert_eq!(session.budget.cost_usd, 0.3);

    session.consume_turn(0.2);
    assert_eq!(session.budget.turns, 2);
    assert_eq!(session.budget.cost_usd, 0.5);
}

#[test]
fn Session_is_budget_exhausted初始为false() {
    let session = Session::new(test_config());
    assert!(!session.is_budget_exhausted());
}

#[test]
fn Session_is_budget_exhausted轮次耗尽时为true() {
    let mut session = Session::new(SessionConfig {
        max_turns: 2,
        max_cost_usd: 100.0,
        ..test_config()
    });
    session.consume_turn(0.0);
    assert!(!session.is_budget_exhausted()); // turns=1 < 2
    session.consume_turn(0.0);
    assert!(session.is_budget_exhausted()); // turns=2 >= 2
}

#[test]
fn Session_is_budget_exhausted成本耗尽时为true() {
    let mut session = Session::new(SessionConfig {
        max_turns: 100,
        max_cost_usd: 1.0,
        ..test_config()
    });
    session.consume_turn(1.5); // cost=1.5 >= 1.0
    assert!(session.is_budget_exhausted());
}

#[test]
fn Session_tool_context携带正确的session_id和workspace() {
    let cfg = test_config();
    let session = Session::new(cfg.clone());
    let ctx = session.tool_context();
    assert_eq!(ctx.session_id, session.id);
    assert_eq!(ctx.workspace, cfg.workspace);
    assert_eq!(ctx.turn, 0); // 初始 turn=0
}

#[test]
fn Session_tool_context的turn随消费更新() {
    let mut session = Session::new(test_config());
    session.consume_turn(0.1);
    let ctx = session.tool_context();
    assert_eq!(ctx.turn, 1);
    session.consume_turn(0.1);
    let ctx = session.tool_context();
    assert_eq!(ctx.turn, 2);
}
