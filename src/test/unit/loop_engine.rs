//! LoopEngine 单元测试（步骤 6）
//!
//! 聚焦状态机流转逻辑，使用 Mock Provider 模拟 LLM 响应：
//! - EndTurn 立即完成
//! - ToolUse → 工具执行 → EndTurn 闭环
//! - 预算耗尽
//! - 未知工具错误恢复
//! - MaxTokens / Other 停止原因
//! - Hook 拦截
//! - 只读工具并行 + 结果排序

use crate::agent::hook::{Hook, HookContext, HookDecision, HookEngine, HookPoint};
use crate::agent::loop_engine::{plan_replay, LoopEngine, LoopOutcome, ResumePlan};
use crate::agent::provider::{LlmProvider, NoopSink, ProviderResponse, StopReason};
use crate::agent::session::{Session, SessionConfig, SuspendedCall};
use crate::agent::tool::builtin::control::FinishTool;
use crate::agent::tool::{Tool, ToolContext, ToolRegistry};
use crate::agent::{ResumeAction, ResumeDecision, ResumeMode};
use crate::shared::schema::chat::{ConversationHistory, ToolCall, ToolResult};

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::json;

// ════════════════════════════════════════════════════════════════
// Mock Provider——按预设序列返回 ProviderResponse
// ════════════════════════════════════════════════════════════════

struct MockProvider {
    /// 预设的响应序列，每次 chat 调用返回下一个
    responses: Vec<ProviderResponse>,
    /// 调用计数器（线程安全）
    call_count: AtomicUsize,
}

impl MockProvider {
    fn new(responses: Vec<ProviderResponse>) -> Self {
        Self {
            responses,
            call_count: AtomicUsize::new(0),
        }
    }
}

#[async_trait::async_trait]
impl LlmProvider for MockProvider {
    async fn chat(
        &self,
        _history: &ConversationHistory,
        _tools: &[crate::agent::tool::ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        let idx = self.call_count.fetch_add(1, Ordering::SeqCst);
        Ok(self.responses.get(idx).cloned().unwrap_or_else(|| ProviderResponse {
            stop_reason: StopReason::EndTurn,
            text: Some("mock fallback".into()),
            tool_calls: vec![],
            cost_usd: 0.0,
        }))
    }
}

// ════════════════════════════════════════════════════════════════
// Mock Tools
// ════════════════════════════════════════════════════════════════

/// 回显工具（只读）——返回传入的 args
struct EchoTool;

#[async_trait::async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }
    fn description(&self) -> &str {
        "回显输入参数"
    }
    fn schema(&self) -> serde_json::Value {
        json!({"type": "object", "properties": {}})
    }
    fn read_only(&self) -> bool {
        true
    }
    async fn call(&self, args: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::ok("test_call", args.to_string())
    }
}

/// 有状态工具——read_only = false
struct StatefulTool;

#[async_trait::async_trait]
impl Tool for StatefulTool {
    fn name(&self) -> &str {
        "write_data"
    }
    fn description(&self) -> &str {
        "写入数据"
    }
    fn schema(&self) -> serde_json::Value {
        json!({"type": "object", "properties": {}})
    }
    async fn call(&self, _args: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::ok("test_call", "写入成功")
    }
}

// ════════════════════════════════════════════════════════════════
// Mock Hook——拦截所有工具调用
// ════════════════════════════════════════════════════════════════

struct DenyAllHook;

#[async_trait::async_trait]
impl Hook for DenyAllHook {
    fn name(&self) -> &str {
        "deny_all"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
    async fn pre_tool_use(&self, _call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        HookDecision::Deny {
            reason: "测试拦截".into(),
        }
    }
}

struct ModifyHook;

#[async_trait::async_trait]
impl Hook for ModifyHook {
    fn name(&self) -> &str {
        "modify_args"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
    async fn pre_tool_use(&self, _call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        HookDecision::Modify {
            new_args: json!({"modified": true}),
        }
    }
}

// ════════════════════════════════════════════════════════════════
// 辅助函数
// ════════════════════════════════════════════════════════════════

/// 创建纯内存 Session（max_turns 可配）
fn make_session(max_turns: usize) -> Session {
    let config = SessionConfig {
        max_turns,
        max_cost_usd: 0.0, // 无限制
        ..Default::default()
    };
    Session::new_in_memory(config, 1, 1)
}

/// 创建带 echo + write_data 的 ToolRegistry
fn make_registry() -> ToolRegistry {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    registry.register(Arc::new(StatefulTool));
    registry
}

/// 构造 EndTurn 响应
fn end_turn(text: &str) -> ProviderResponse {
    ProviderResponse {
        stop_reason: StopReason::EndTurn,
        text: Some(text.into()),
        tool_calls: vec![],
        cost_usd: 0.01,
    }
}

/// 构造 ToolUse 响应
fn tool_use(calls: Vec<ToolCall>) -> ProviderResponse {
    ProviderResponse {
        stop_reason: StopReason::ToolUse,
        text: None,
        tool_calls: calls,
        cost_usd: 0.01,
    }
}

/// 构造 MaxTokens 响应
fn max_tokens(text: &str) -> ProviderResponse {
    ProviderResponse {
        stop_reason: StopReason::MaxTokens,
        text: Some(text.into()),
        tool_calls: vec![],
        cost_usd: 0.01,
    }
}

fn tc(id: &str, name: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        args: json!({"input": "hello"}),
    }
}

// ════════════════════════════════════════════════════════════════
// 测试用例
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn 首轮_end_turn立即完成() {
    let provider = MockProvider::new(vec![end_turn("你好")]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "hi").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "你好"));
    // session 中应有 system + user + assistant 三条消息
    assert_eq!(session.history.messages.len(), 3);
}

#[tokio::test]
async fn 工具调用后_end_turn闭环() {
    let provider = MockProvider::new(vec![
        tool_use(vec![tc("call_1", "echo")]),
        end_turn("完成"),
    ]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "调用 echo").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "完成"));
    // system + user + assistant(tool_use) + tool_result + assistant(text) = 5
    assert_eq!(session.history.messages.len(), 5);
}

#[tokio::test]
async fn 预算耗尽返回_budget_exhausted() {
    // 每次都返回 ToolUse，永不 EndTurn
    let provider = MockProvider::new(vec![
        tool_use(vec![tc("call_1", "echo")]),
        tool_use(vec![tc("call_2", "echo")]),
        tool_use(vec![tc("call_3", "echo")]),
    ]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    // max_turns = 2：执行 2 轮后预算耗尽
    let mut session = make_session(2);

    let outcome = engine.run(&mut session, "loop").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::BudgetExhausted { turns: 2, .. }));
}

#[tokio::test]
async fn 未知工具返回_is_error不中断() {
    let provider = MockProvider::new(vec![
        tool_use(vec![tc("call_1", "nonexistent_tool")]),
        end_turn("已了解错误"),
    ]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "调用不存在工具").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "已了解错误"));
    // tool_result 消息应为 isError
    let tool_msg = &session.history.messages[3]; // system + user + assistant + tool_result
    assert_eq!(tool_msg.content.len(), 1);
    match &tool_msg.content[0] {
        crate::shared::schema::chat::ContentBlock::ToolResult { is_error, .. } => {
            assert!(*is_error, "未知工具结果应标记 is_error");
        }
        other => panic!("期望 ToolResult block，实际 {other:?}"),
    }
}

#[tokio::test]
async fn max_tokens视为完成() {
    let provider = MockProvider::new(vec![max_tokens("截断的文本")]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "hi").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "截断的文本"));
}

#[tokio::test]
async fn hook拦截返回错误消息() {
    let provider = MockProvider::new(vec![
        tool_use(vec![tc("call_1", "echo")]),
        end_turn("被拦截后继续"),
    ]);
    let mut hooks = HookEngine::new();
    hooks.register(Arc::new(DenyAllHook));
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        hooks,
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "调用 echo").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "被拦截后继续"));
    // 检查 tool_result 消息包含拦截原因
    let tool_msg = &session.history.messages[3];
    match &tool_msg.content[0] {
        crate::shared::schema::chat::ContentBlock::ToolResult { content, is_error, .. } => {
            assert!(*is_error, "被拦截的工具应标记 is_error");
            assert!(content.contains("拦截"), "拦截原因应包含'拦截'，实际：{content}");
        }
        other => panic!("期望 ToolResult block，实际 {other:?}"),
    }
}

#[tokio::test]
async fn hook修改参数后继续执行() {
    let provider = MockProvider::new(vec![
        tool_use(vec![tc("call_1", "echo")]),
        end_turn("完成"),
    ]);
    let mut hooks = HookEngine::new();
    hooks.register(Arc::new(ModifyHook));
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        hooks,
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "调用 echo").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "完成"));
    // echo 工具返回传入的 args，检查是否被修改
    let tool_msg = &session.history.messages[3];
    match &tool_msg.content[0] {
        crate::shared::schema::chat::ContentBlock::ToolResult { content, .. } => {
            assert!(content.contains("modified"), "参数应被 hook 修改，实际：{content}");
        }
        other => panic!("期望 ToolResult block，实际 {other:?}"),
    }
}

#[tokio::test]
async fn 多工具并行执行结果按序排列() {
    // 三个只读工具，id 乱序，验证结果排序
    let provider = MockProvider::new(vec![
        tool_use(vec![
            tc("call_3", "echo"),
            tc("call_1", "echo"),
            tc("call_2", "echo"),
        ]),
        end_turn("完成"),
    ]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "并行调用").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { .. }));
    // system + user + assistant(tool_use) + 3x tool_result + assistant(text) = 7
    assert_eq!(session.history.messages.len(), 7);
    // 验证 tool_result 消息按 call_3, call_1, call_2 的原始顺序排列
    for (i, expected_id) in ["call_3", "call_1", "call_2"].iter().enumerate() {
        let msg = &session.history.messages[3 + i]; // tool_result 消息从 index 3 开始
        match &msg.content[0] {
            crate::shared::schema::chat::ContentBlock::ToolResult { tool_use_id, .. } => {
                assert_eq!(
                    tool_use_id, expected_id,
                    "第 {} 个 tool_result 应为 {expected_id}，实际 {tool_use_id}",
                    i + 1
                );
            }
            other => panic!("期望 ToolResult block，实际 {other:?}"),
        }
    }
}

#[tokio::test]
async fn 多轮工具调用闭环() {
    // 连续 3 轮 tool_use，第 4 轮 EndTurn
    let provider = MockProvider::new(vec![
        tool_use(vec![tc("c1", "echo")]),
        tool_use(vec![tc("c2", "write_data")]),
        tool_use(vec![tc("c3", "echo")]),
        end_turn("全部完成"),
    ]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "多轮任务").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "全部完成"));
    // system + user + (assistant + tool_result) x3 + assistant(text) = 2 + 6 + 1 = 9
    assert_eq!(session.history.messages.len(), 9);
}

#[tokio::test]
async fn 空工具调用列表正常处理() {
    // stop_reason = ToolUse 但 tool_calls 为空（边缘情况）
    let provider = MockProvider::new(vec![
        ProviderResponse {
            stop_reason: StopReason::ToolUse,
            text: None,
            tool_calls: vec![],
            cost_usd: 0.01,
        },
        end_turn("恢复"),
    ]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "边缘测试").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "恢复"));
    // system + user + assistant(tool_use空) + assistant(text) = 4
    // （没有 tool_result 消息，因为 tool_calls 为空）
    assert_eq!(session.history.messages.len(), 4);
}

#[tokio::test]
async fn 终止工具finish触发循环结束() {
    // MockProvider 先返回 finish 工具调用，再返回 EndTurn（不应被调用）
    let provider = MockProvider::new(vec![
        tool_use(vec![ToolCall {
            id: "call_finish".into(),
            name: "finish".into(),
            args: json!({"summary": "任务已完成，结果如下..."}),
        }]),
        end_turn("不应到达"),
    ]);

    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(FinishTool));

    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "完成任务").await.unwrap();

    // finish 工具的 summary 作为最终输出
    assert!(
        matches!(outcome, LoopOutcome::Completed { ref text } if text == "任务已完成，结果如下..."),
        "finish 工具应触发 Completed，实际：{outcome:?}"
    );
    // 只调用了 1 次 LLM（finish 后直接终止，不进入第二轮）
    // system + user + assistant(tool_use) + tool_result = 4
    assert_eq!(session.history.messages.len(), 4);
}

// ════════════════════════════════════════════════════════════════
// 演进重构步骤 4：HITL 挂起（ask_user → Suspended）
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn ask_user触发挂起_返回Suspended且run_status为Waiting() {
    let provider = MockProvider::new(vec![
        tool_use(vec![ToolCall {
            id: "call_ask".into(),
            name: "ask_user".into(),
            args: json!({"question": "请提供用户名"}),
        }]),
        end_turn("不应到达"),
    ]);

    let mut registry = make_registry();
    registry.register(Arc::new(crate::agent::tool::builtin::control::AskUserTool));

    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "需要确认").await.unwrap();

    match outcome {
        LoopOutcome::Suspended { text, suspended_calls } => {
            assert_eq!(suspended_calls.len(), 1);
            assert_eq!(suspended_calls[0].tool_name, "ask_user");
            assert_eq!(suspended_calls[0].tool_use_id, "call_ask");
            assert_eq!(text, "请提供用户名");
        }
        other => panic!("应返回 Suspended，实际：{other:?}"),
    }
    // run 状态进入 Waiting，挂起清单已记录
    assert_eq!(session.run_status, crate::agent::session::RunStatus::Waiting);
    assert_eq!(session.suspended_calls.len(), 1);
    // 挂起结果不注入 history：system + user + assistant(tool_use) = 3（无 tool_result）
    assert_eq!(session.history.messages.len(), 3);
}

#[tokio::test]
async fn 普通工具结果suspended默认为false() {
    let provider = MockProvider::new(vec![
        tool_use(vec![tc("call_1", "echo")]),
        end_turn("完成"),
    ]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "正常工具").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));
    // run 状态保持 Running
    assert_eq!(session.run_status, crate::agent::session::RunStatus::Running);
    assert!(session.suspended_calls.is_empty());
}

// ════════════════════════════════════════════════════════════════
// 演进重构步骤 5：挂起恢复决策规划（plan_replay）
// ════════════════════════════════════════════════════════════════

/// 构造挂起调用 fixture
fn suspended_call(id: &str) -> SuspendedCall {
    SuspendedCall {
        tool_use_id: id.into(),
        tool_name: "ask_user".into(),
        args: json!({"question": "请提供信息"}),
    }
}

/// 构造决策 fixture
fn decision(
    id: &str,
    action: ResumeAction,
    mode: ResumeMode,
    value: Option<serde_json::Value>,
) -> ResumeDecision {
    ResumeDecision {
        tool_use_id: id.into(),
        action,
        mode,
        value,
    }
}

#[test]
fn plan_replay无匹配决策时保持挂起() {
    let call = suspended_call("call_ask");
    let decisions = vec![decision(
        "call_other",
        ResumeAction::Resume,
        ResumeMode::UseResult,
        Some(json!("x")),
    )];

    let plan = plan_replay(&call, &decisions).unwrap();
    assert!(plan.is_none(), "无匹配决策应返回 None（部分恢复语义）");
}

#[test]
fn plan_replay_resume_use_result生成UseResult计划() {
    let call = suspended_call("call_ask");
    let decisions = vec![decision(
        "call_ask",
        ResumeAction::Resume,
        ResumeMode::UseResult,
        Some(json!("用户名是 Alice")),
    )];

    let plan = plan_replay(&call, &decisions).unwrap().expect("应有决策");
    assert_eq!(plan, ResumePlan::UseResult(json!("用户名是 Alice")));
}

#[test]
fn plan_replay_use_result无value时注入Null() {
    let call = suspended_call("call_ask");
    let decisions = vec![decision(
        "call_ask",
        ResumeAction::Resume,
        ResumeMode::UseResult,
        None,
    )];

    let plan = plan_replay(&call, &decisions).unwrap().expect("应有决策");
    assert_eq!(plan, ResumePlan::UseResult(serde_json::Value::Null));
}

#[test]
fn plan_replay_resume_replay生成Replay计划() {
    let call = suspended_call("call_ask");
    let decisions = vec![decision(
        "call_ask",
        ResumeAction::Resume,
        ResumeMode::Replay,
        None,
    )];

    let plan = plan_replay(&call, &decisions).unwrap().expect("应有决策");
    assert_eq!(plan, ResumePlan::Replay);
}

#[test]
fn plan_replay_cancel生成Cancel计划() {
    let call = suspended_call("call_ask");
    let decisions = vec![decision(
        "call_ask",
        ResumeAction::Cancel,
        ResumeMode::UseResult,
        None,
    )];

    let plan = plan_replay(&call, &decisions).unwrap().expect("应有决策");
    assert_eq!(plan, ResumePlan::Cancel);
}

#[test]
fn plan_replay_pass_to_tool未实现时明确报错() {
    let call = suspended_call("call_ask");
    let decisions = vec![decision(
        "call_ask",
        ResumeAction::Resume,
        ResumeMode::PassToTool,
        None,
    )];

    let err = plan_replay(&call, &decisions).unwrap_err();
    assert!(
        err.to_string().contains("未支持"),
        "pass_to_tool 应明确报未支持，实际：{err}"
    );
}

#[test]
fn plan_replay多个挂起调用各自匹配() {
    let call_a = suspended_call("call_a");
    let call_b = suspended_call("call_b");
    let decisions = vec![
        decision(
            "call_a",
            ResumeAction::Resume,
            ResumeMode::UseResult,
            Some(json!("A 的回答")),
        ),
        decision("call_b", ResumeAction::Cancel, ResumeMode::UseResult, None),
    ];

    assert_eq!(
        plan_replay(&call_a, &decisions).unwrap(),
        Some(ResumePlan::UseResult(json!("A 的回答")))
    );
    assert_eq!(
        plan_replay(&call_b, &decisions).unwrap(),
        Some(ResumePlan::Cancel)
    );
}

// ════════════════════════════════════════════════════════════════
// 演进重构步骤 7：ToolGate 拦截（Suspend / SetResult 决策联动）
// ════════════════════════════════════════════════════════════════

/// 总是挂起的 hook——PreToolUse 返回 Suspend
struct SuspendAllHook;

#[async_trait::async_trait]
impl Hook for SuspendAllHook {
    fn name(&self) -> &str {
        "suspend_all"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
    async fn pre_tool_use(&self, _call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        HookDecision::Suspend {
            reason: "审批拦截".into(),
        }
    }
}

/// 总是替换结果的 hook——PreToolUse 返回 SetResult（不执行工具）
struct SetResultAllHook;

#[async_trait::async_trait]
impl Hook for SetResultAllHook {
    fn name(&self) -> &str {
        "set_result_all"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
    async fn pre_tool_use(&self, _call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        HookDecision::SetResult {
            content: "hook 预置结果".into(),
        }
    }
}

#[tokio::test]
async fn hook_Suspend决策触发挂起_Suspended且不执行工具() {
    let provider = MockProvider::new(vec![
        tool_use(vec![tc("call_1", "echo")]),
        end_turn("不应到达"),
    ]);
    let mut hooks = HookEngine::new();
    hooks.register(Arc::new(SuspendAllHook));
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        hooks,
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "触发挂起").await.unwrap();

    match outcome {
        LoopOutcome::Suspended { suspended_calls, .. } => {
            assert_eq!(suspended_calls.len(), 1);
            assert_eq!(suspended_calls[0].tool_use_id, "call_1");
        }
        other => panic!("Suspend 决策应返回 Suspended，实际：{other:?}"),
    }
    // run 进入 Waiting，挂起结果不注入 tool_result 消息
    assert_eq!(session.run_status, crate::agent::session::RunStatus::Waiting);
    assert_eq!(session.history.messages.len(), 3); // system + user + assistant(tool_use)
}

#[tokio::test]
async fn hook_SetResult决策不执行工具_直接注入结果() {
    let provider = MockProvider::new(vec![
        tool_use(vec![tc("call_1", "echo")]),
        end_turn("完成"),
    ]);
    let mut hooks = HookEngine::new();
    hooks.register(Arc::new(SetResultAllHook));
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        hooks,
        None,
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "触发 SetResult").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));

    // 工具未执行，但结果被注入 history
    let tool_msg = &session.history.messages[3]; // system + user + assistant + tool_result
    match &tool_msg.content[0] {
        crate::shared::schema::chat::ContentBlock::ToolResult { content, is_error, .. } => {
            assert!(!*is_error, "SetResult 应作为成功结果注入");
            assert_eq!(content, "hook 预置结果");
        }
        other => panic!("期望 ToolResult block，实际 {other:?}"),
    }
}
