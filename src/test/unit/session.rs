//! Session 管理（plan 03 步骤 4 重构后）单元测试。
//!
//! 聚焦纯逻辑：
//! - `Budget`：预算追踪（轮次/成本边界、无限制模式、累加）
//! - `SessionConfig`：默认值合理性
//! - `Session`：创建初始化（产品级 + 纯内存）、消息追加、预算消费、工具上下文构造、workspace 派生、checkpoint 恢复

// 测试函数名含英文术语（Budget/Session/turn/cost 等），允许 non_snake_case
#![allow(non_snake_case)]

use std::path::PathBuf;

use crate::agent::session::{Budget, Session, SessionConfig};
use crate::agent::store::CheckpointRestore;
use crate::shared::schema::chat::{Message, MessageRole};

// ── fixture ──────────────────────────────────────────────

/// 构造测试用的默认配置（覆盖系统提示词，其余用默认值）
fn test_config() -> SessionConfig {
    SessionConfig {
        system_prompt: "你是测试助手".into(),
        workspace_root: PathBuf::from("/tmp/ws-test"),
        max_turns: 5,
        max_cost_usd: 1.0,
        tool_timeout_secs: 10,
        compaction_threshold: 400_000,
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
    assert_eq!(cfg.max_turns, 0);
    assert_eq!(cfg.max_cost_usd, 5.0);
    assert_eq!(cfg.tool_timeout_secs, 30);
    assert_eq!(cfg.compaction_threshold, 400_000);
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

// ── ensure_workspace（canonicalize 回归测试）──

/// 回归测试：相对路径 workspace_root 经 ensure_workspace 后必须变为绝对路径。
///
/// Bug 背景：config.toml 中 `workspace = "./workspace"` 为相对路径，
/// `derive_workspace` 派生出 `./workspace/conv-{id}` 仍为相对路径。
/// DenoRunner 同时设置 `current_dir(ws)` 和传相对 `script_path` 参数，
/// 导致 Deno 解析为 `CWD/ws/ws/...`（路径重复）→ Module not found。
/// `ensure_workspace` 中 canonicalize 从源头消除此问题。
#[tokio::test]
async fn ensure_workspace将相对路径规范化为绝对路径() {
    let cfg = SessionConfig {
        system_prompt: "测试".into(),
        workspace_root: PathBuf::from("./tmp-ws-canonical-test"),
        max_turns: 5,
        max_cost_usd: 1.0,
        tool_timeout_secs: 10,
        compaction_threshold: 400_000,
    };
    let mut session = Session::new(cfg, 999, 1, 1);

    // 调用前：workspace 应为相对路径（./tmp-ws-canonical-test/conv-999）
    assert!(!session.workspace.is_absolute(),
        "调用前 workspace 应为相对路径，实际：{}", session.workspace.display());

    session.ensure_workspace().await.unwrap();

    // 调用后：workspace 必须为绝对路径（canonicalize 生效）
    assert!(session.workspace.is_absolute(),
        "调用后 workspace 应为绝对路径，实际：{}", session.workspace.display());

    // 清理临时目录
    let _ = tokio::fs::remove_dir_all(&session.workspace).await;
    // 清理 workspace_root（canonicalize 只改了 session.workspace，root 临时目录在 parent）
    let _ = tokio::fs::remove_dir_all("./tmp-ws-canonical-test").await;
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
// Session::restore_from_snapshot（演进重构步骤 3：checkpoint 恢复）
// ════════════════════════════════════════════════════════════════

#[test]
fn restore_from_snapshot恢复预算与消息窗口() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    // 预置一条旧消息（恢复时应被替换为快照消息）
    session.append(Message::user("旧消息").with_turn(1));

    let restore = CheckpointRestore {
        status: "completed".into(),
        batch: 2,
        turn: 3,
        total_turns: 5,
        cost_usd: 0.05,
        state: None,
        messages: vec![Message::assistant_text("恢复的消息")],
        summary: None,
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
        batch: 1,
        turn: 1,
        total_turns: 2,
        cost_usd: 0.01,
        state: None,
        messages: vec![Message::user("恢复的消息")],
        summary: None,
    };
    session.restore_from_snapshot(restore);

    // 无 system 可保留 → 仅快照消息
    assert_eq!(session.history.messages.len(), 1);
    assert!(matches!(session.history.messages[0].role, MessageRole::User));
}

// ════════════════════════════════════════════════════════════════
// Budget batch 计数（ADR-006：batch + 相对 turn + 累计 total_turns）
// ════════════════════════════════════════════════════════════════

#[test]
fn Budget_start_batch_首次输入batch为1() {
    let mut budget = Budget::new(10, 5.0);
    budget.start_batch();
    assert_eq!(budget.batch, 1);
    assert_eq!(budget.turns, 0);
    assert_eq!(budget.total_turns, 0);
}

#[test]
fn Budget_start_batch_多次输入batch递增turn归零() {
    let mut budget = Budget::new(10, 5.0);
    budget.start_batch();
    budget.consume(0.1);
    budget.consume(0.1);
    budget.start_batch();
    budget.consume(0.1);
    budget.start_batch(); // 第 3 次

    assert_eq!(budget.batch, 3);
    assert_eq!(budget.turns, 0, "turn 应在 start_batch 后归零");
    assert_eq!(budget.total_turns, 3, "累计轮次只由 consume 增加，不受 start_batch 影响");
}

#[test]
fn Budget_consume_累加turns与total_turns() {
    let mut budget = Budget::new(10, 5.0);
    budget.start_batch();
    budget.consume(0.0);
    budget.consume(0.0);
    budget.consume(0.0);
    assert_eq!(budget.turns, 3);
    assert_eq!(budget.total_turns, 3);

    // 新批次：turns 归零重计，total_turns 继续累计
    budget.start_batch();
    budget.consume(0.0);
    budget.consume(0.0);
    assert_eq!(budget.turns, 2);
    assert_eq!(budget.total_turns, 5);
}

#[test]
fn Budget_is_within_按batch内turn熔断() {
    // 显式 max_turns 按 batch 内相对轮次生效（ADR-006 修订 ADR-005 熔断基准）
    let mut budget = Budget::new(2, 100.0);
    budget.start_batch();
    budget.consume(0.0); // turn 1
    assert!(budget.is_within());
    budget.consume(0.0); // turn 2
    assert!(!budget.is_within(), "batch 内第 2 轮后应超出配额");

    // 跨 batch 重新计数：新批次获得完整配额
    budget.start_batch();
    assert!(budget.is_within());
    budget.consume(0.0);
    budget.consume(0.0);
    assert!(!budget.is_within());
}

// ════════════════════════════════════════════════════════════════
// Session::restore_from_snapshot（ADR-006：batch / total_turns 恢复）
// ════════════════════════════════════════════════════════════════

#[test]
fn restore_from_snapshot_恢复batch与total_turns() {
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    let restore = CheckpointRestore {
        status: "running".into(),
        batch: 2,
        turn: 1,
        total_turns: 6,
        cost_usd: 0.5,
        state: None,
        messages: vec![],
        summary: None,
    };
    session.restore_from_snapshot(restore);

    assert_eq!(session.budget.batch, 2, "batch 应还原");
    assert_eq!(session.budget.turns, 1, "batch 内轮次应还原");
    assert_eq!(session.budget.total_turns, 6, "会话累计轮次应还原");
    assert_eq!(session.budget.cost_usd, 0.5, "成本应还原");
}

#[test]
fn restore_from_snapshot_旧快照batch0保持0首次输入置1() {
    // 旧快照 / 无快照的 batch=0 表示「尚无输入」：restore 直接赋值；
    // 首次用户输入 start_batch 后 = batch 1（旧快照归一生效于 load_checkpoint）
    let mut session = Session::new_in_memory(test_config(), 1, 1);
    let restore = CheckpointRestore {
        status: "running".into(),
        batch: 0,
        turn: 0,
        total_turns: 0,
        cost_usd: 0.0,
        state: None,
        messages: vec![],
        summary: None,
    };
    session.restore_from_snapshot(restore);
    assert_eq!(session.budget.batch, 0);

    session.start_batch();
    assert_eq!(session.budget.batch, 1, "首次输入应开启 batch 1");
    assert_eq!(session.budget.turns, 0);
}

// ════════════════════════════════════════════════════════════════
// Session::restore_from_snapshot（演进重构步骤 5：挂起状态恢复）
// ════════════════════════════════════════════════════════════════

#[test]
fn restore_from_snapshot_waiting时恢复run_status与挂起清单() {
    use crate::agent::session::RunStatus;

    let mut session = Session::new_in_memory(test_config(), 1, 1);
    let restore = CheckpointRestore {
        status: "waiting".into(),
        batch: 1,
        turn: 2,
        total_turns: 3,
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
        summary: None,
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
        batch: 1,
        turn: 1,
        total_turns: 2,
        cost_usd: 0.01,
        state: Some(serde_json::json!({"other": 1})),
        messages: vec![],
        summary: None,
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
        batch: 2,
        turn: 3,
        total_turns: 5,
        cost_usd: 0.05,
        state: None,
        messages: vec![],
        summary: None,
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
        batch: 1,
        turn: 1,
        total_turns: 2,
        cost_usd: 0.01,
        state: None,
        messages: vec![],
        summary: None,
    };
    session.restore_from_snapshot(restore);

    assert_eq!(session.run_status, RunStatus::Running);
    assert!(session.suspended_calls.is_empty());
}
