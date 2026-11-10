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

use crate::agent::context::ContextConfig;
use crate::agent::hook::{
    Hook, HookContext, HookDecision, HookEngine, HookPoint, InferenceRequest,
};
use crate::agent::loop_engine::{plan_replay, LoopEngine, LoopOutcome, ResumePlan};
use crate::agent::provider::{LlmProvider, NoopSink, ProviderResponse, StopReason, StreamEventSink};
use crate::agent::session::{RunStatus, Session, SessionConfig, SuspendedCall};
use crate::agent::tool::builtin::control::FinishTool;
use crate::agent::tool::{Tool, ToolContext, ToolRegistry};
use crate::agent::{ResumeAction, ResumeDecision, ResumeMode};
use crate::shared::schema::chat::{ContentBlock, ConversationHistory, MessageRole, ToolCall, ToolResult};
use crate::shared::schema::stream::AgentStreamEvent;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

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
            reasoning: None,
                model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    }))
    }
}

// ════════════════════════════════════════════════════════════════
// Error Provider——模拟 LLM 调用失败（400 Bad Request / 网络中断等）
// ════════════════════════════════════════════════════════════════

/// 总是返回错误的 Provider，用于测试 LLM 失败兜底
struct ErrorProvider;

#[async_trait::async_trait]
impl LlmProvider for ErrorProvider {
    async fn chat(
        &self,
        _history: &ConversationHistory,
        _tools: &[crate::agent::tool::ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        Err(anyhow::anyhow!(
            "HTTP error. Status: 400 Bad Request. \
             Body: {{\"error\":{{\"message\":\"Messages with role 'tool' must be a response to a preceding message with 'tool_calls'\"}}}}"
        ))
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

/// 有状态工具——read_only = false（模拟 write_file：path 参数）
///
/// 真实写入 workspace 落盘（对齐 WriteFileTool 行为），让 batch 末 workspace walker
/// 能 stat 到文件大小（suffix/size 断言才有意义）。
struct StatefulTool;

#[async_trait::async_trait]
impl Tool for StatefulTool {
    fn name(&self) -> &str {
        "write_file"
    }
    fn description(&self) -> &str {
        "写入数据"
    }
    fn schema(&self) -> serde_json::Value {
        json!({"type": "object", "properties": {}})
    }
    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        match args["path"].as_str() {
            Some(path) => {
                let content = args["content"].as_str().unwrap_or("");
                if let Some(full) =
                    crate::shared::schema::artifact::resolve_workspace_path(&ctx.workspace, path)
                {
                    if let Some(parent) = full.parent() {
                        let _ = tokio::fs::create_dir_all(parent).await;
                    }
                    let _ = tokio::fs::write(&full, content).await;
                }
                ToolResult::ok("test_call", format!("写入成功：{path}"))
            }
            None => ToolResult::ok("test_call", "写入成功"),
        }
    }
}

/// 失败的产物工具——模拟 write_file 写失败（is_error，不触发三动作）
struct FailingWriteTool;

#[async_trait::async_trait]
impl Tool for FailingWriteTool {
    fn name(&self) -> &str {
        "write_file"
    }
    fn description(&self) -> &str {
        "写入数据（总是失败）"
    }
    fn schema(&self) -> serde_json::Value {
        json!({"type": "object", "properties": {}})
    }
    async fn call(&self, _args: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::error("test_call", "写入失败：磁盘错误")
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
        max_cost_cny: 0.0, // 无限制
        ..Default::default()
    };
    Session::new_in_memory(config, 1, 1)
}

/// 创建带 echo + write_file 的 ToolRegistry
fn make_registry() -> ToolRegistry {
    let registry = ToolRegistry::new();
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
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    }
}

/// 构造 ToolUse 响应
fn tool_use(calls: Vec<ToolCall>) -> ProviderResponse {
    ProviderResponse {
        stop_reason: StopReason::ToolUse,
        text: None,
        tool_calls: calls,
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    }
}

/// 构造 MaxTokens 响应
fn max_tokens(text: &str) -> ProviderResponse {
    ProviderResponse {
        stop_reason: StopReason::MaxTokens,
        text: Some(text.into()),
        tool_calls: vec![],
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    }
}

fn tc(id: &str, name: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        args: json!({"input": "hello"}),
    }
}

/// 构造 finish 工具调用响应（summary 参数可配，供终止路径用例复用）
fn finish_use(summary: &str) -> ProviderResponse {
    tool_use(vec![ToolCall {
        id: "call_finish".into(),
        name: "finish".into(),
        args: json!({ "summary": summary }),
    }])
}

/// 构造「正文 + finish 工具调用」同响应（正文+工具同响应场景，如模型边输出答案边调 finish）
fn finish_use_with_text(body: &str, summary: &str) -> ProviderResponse {
    ProviderResponse {
        stop_reason: StopReason::ToolUse,
        text: Some(body.into()),
        tool_calls: vec![ToolCall {
            id: "call_finish".into(),
            name: "finish".into(),
            args: json!({ "summary": summary }),
        }],
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    }
}

// ════════════════════════════════════════════════════════════════
// RecordingSink——录制发布的事件序列（纯内存断言用）
// ════════════════════════════════════════════════════════════════

/// 录制 sink：捕获 LoopEngine 发布的事件序列（纯内存断言用，仅测试内使用不 pub）
struct RecordingSink {
    events: Mutex<Vec<AgentStreamEvent>>,
}

impl RecordingSink {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }

    /// 返回当前已录制的事件快照
    fn snapshot(&self) -> Vec<AgentStreamEvent> {
        self.events.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl StreamEventSink for RecordingSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        self.events.lock().unwrap().push(event);
        Ok(())
    }
}

// ════════════════════════════════════════════════════════════════
// 测试用例
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn llm调用失败返回_failed闭环() {
    // ErrorProvider 总是返回 Err——模拟 LLM 400 Bad Request
    let engine = LoopEngine::new(
        Box::new(ErrorProvider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "hi").await.unwrap();

    match outcome {
        LoopOutcome::Failed { reason, turns, .. } => {
            assert!(
                reason.contains("400 Bad Request"),
                "失败原因应含原始错误，实际：{reason}"
            );
            assert_eq!(turns, 0, "首轮即失败，turns 应为 0");
        }
        other => panic!("LLM 失败应返回 Failed，实际：{other:?}"),
    }
    // 用户消息应已入 history（兜底不吞消息）
    assert!(
        session.history.messages.len() >= 2, // system + user
        "history 应至少包含 system + user 消息"
    );
}

#[tokio::test]
async fn 首轮_end_turn立即完成() {
    let provider = MockProvider::new(vec![end_turn("你好")]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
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
        ContextConfig::default(),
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
        ContextConfig::default(),
    );
    // max_turns = 2：执行 2 轮后预算耗尽
    let mut session = make_session(2);

    let outcome = engine.run(&mut session, "loop").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::BudgetExhausted { turns: 2, .. }));
}

#[tokio::test]
async fn 默认无限制时轮次不终止直到_end_turn() {
    // 55 轮 ToolUse（超过旧默认 50）+ 最后 EndTurn；max_turns = 0 无限制
    let mut responses: Vec<ProviderResponse> = (0..55)
        .map(|i| tool_use(vec![tc(&format!("call_{i}"), "echo")]))
        .collect();
    responses.push(end_turn("完成"));
    let provider = MockProvider::new(responses);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(0);

    let outcome = engine.run(&mut session, "长任务").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "完成"));
    // 55 轮 ToolUse + 末轮 EndTurn = 56 轮，均未被轮次预算截断（超过旧默认 50）
    assert_eq!(session.budget.turns, 56);
}

#[tokio::test]
async fn 成本上限耗尽返回_budget_exhausted() {
    // 成本口径（ADR-063 修订）：每轮成本来自 save_usage 落库返回值（人民币），
    // 单测无 DB store（turn_cost 恒 0），故以快照恢复预置「已耗成本达上限」，
    // 验证 is_within 成本分支的熔断判定与 BudgetExhausted 返回路径；
    // 多轮成本累计语义由带真实 DB 的集成测试覆盖（checkpoint_smoke / worker_smoke）
    let provider = MockProvider::new(vec![tool_use(vec![tc("call_1", "echo")])]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = Session::new_in_memory(
        SessionConfig {
            max_turns: 100,     // 轮次不限制，仅成本维度熔断
            max_cost_cny: 0.03, // 成本上限
            ..Default::default()
        },
        1,
        1,
    );
    // 快照恢复：已耗成本已达上限（0.03 ≥ 0.03），本 batch 首轮结束即熔断
    session.restore_from_snapshot(crate::agent::store::CheckpointRestore {
        status: "running".into(),
        batch: 1,
        turn: 3,
        total_turns: 3,
        cost_cny: 0.03,
        state: None,
        messages: Vec::new(),
        summary: None,
    });

    let outcome = engine.run(&mut session, "cost loop").await.unwrap();

    match outcome {
        LoopOutcome::BudgetExhausted { turns, cost_cny, .. } => {
            // start_batch 后 turns 归零，首轮响应处理后 consume_turn → turns = 1
            assert_eq!(turns, 1);
            assert!(cost_cny >= 0.03, "成本应达到上限，实际 {cost_cny}");
        }
        other => panic!("期望 BudgetExhausted，实际 {other:?}"),
    }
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
        ContextConfig::default(),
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
        ContextConfig::default(),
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
        ContextConfig::default(),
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
        ContextConfig::default(),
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
        ContextConfig::default(),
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
        tool_use(vec![tc("c2", "write_file")]),
        tool_use(vec![tc("c3", "echo")]),
        end_turn("全部完成"),
    ]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "多轮任务").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "全部完成"));
    // system + user + (assistant + tool_result) x3 + assistant(text) = 2 + 6 + 1 = 9
    assert_eq!(session.history.messages.len(), 9);
}

#[tokio::test]
async fn 空工具调用列表_提前终止不产生脏消息() {
    // ToolUse 但无工具调用（capture 异常 / 模型异常）：空响应防御应直接终止，
    // 不产生空 assistant 消息、不进入下一轮循环（避免无限空转）
    let provider = MockProvider::new(vec![
        ProviderResponse {
            stop_reason: StopReason::ToolUse,
            text: None,
            tool_calls: vec![],
            reasoning: None,
                model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    },
        end_turn("不应到达"),
    ]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "边缘测试").await.unwrap();

    // 空响应直接 Completed（空文本），不进入第二轮
    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text.is_empty()));
    // system + user = 2（空 assistant 消息不 append，不落盘）
    assert_eq!(session.history.messages.len(), 2);
}

#[tokio::test]
async fn 空文本响应_提前终止不产生空消息() {
    // EndTurn 但文本为空（EMPTY CHOICE 场景）：不应产生 [{"text":""}] 脏消息
    let provider = MockProvider::new(vec![ProviderResponse {
        stop_reason: StopReason::EndTurn,
        text: Some(String::new()),
        tool_calls: vec![],
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    }]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "hi").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text.is_empty()));
    // system + user = 2（无空 assistant 消息）
    assert_eq!(session.history.messages.len(), 2);
    // 预算仍计入
    assert_eq!(session.budget.turns, 1);
}

#[tokio::test]
async fn 终止工具finish触发循环结束() {
    // MockProvider 先返回 finish 工具调用，再返回 EndTurn（不应被调用）
    let provider = MockProvider::new(vec![finish_use("任务已完成，结果如下..."), end_turn("不应到达")]);

    let registry = ToolRegistry::new();
    registry.register(Arc::new(FinishTool));

    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "完成任务").await.unwrap();

    // finish 工具的 summary 作为最终输出
    assert!(
        matches!(outcome, LoopOutcome::Completed { ref text } if text == "任务已完成，结果如下..."),
        "finish 工具应触发 Completed，实际：{outcome:?}"
    );
    // 只调用了 1 次 LLM（finish 后直接终止，不进入第二轮）
    // system + user + assistant(tool_use) + tool_result + 物化 assistant(text) = 5（ADR-027）
    assert_eq!(session.history.messages.len(), 5);
    // 物化消息形态：最后一条为 assistant text 消息，文本与 summary 一致（恒有消息承载不变式）
    let last = session.history.messages.last().unwrap();
    assert!(matches!(last.role, MessageRole::Assistant));
    assert!(
        matches!(&last.content[..], [ContentBlock::Text { text }] if text == "任务已完成，结果如下..."),
        "物化消息应为 assistant text 块，实际：{:?}",
        last.content
    );
}

#[tokio::test]
async fn finish正文与工具同响应_豁免物化不发布summary事件() {
    // 模型边输出真实正文、边在同一响应调 finish（正文+工具同响应，复原批次 2 吞输出场景）
    let provider =
        MockProvider::new(vec![finish_use_with_text("已整理可用工具共 13 个，分类如下...", "已完成整理")]);
    let registry = ToolRegistry::new();
    registry.register(Arc::new(FinishTool));

    let sink = Arc::new(RecordingSink::new());
    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        HookEngine::new(),
        None,
        sink.clone(),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "罗列工具").await.unwrap();

    // 最终输出 = 正文 + "\n\n" + summary（无论正文是否存在，summary 恒拼入最终输出）
    assert!(
        matches!(
            outcome,
            LoopOutcome::Completed { ref text } if text == "已整理可用工具共 13 个，分类如下...\n\n已完成整理"
        ),
        "有正文时最终输出应为 正文+\\n\\n+summary，实际：{outcome:?}"
    );
    // system + user + assistant(正文+tool_use) + tool_result = 4：无第 5 条物化消息
    assert_eq!(session.history.messages.len(), 4);
    let assistant = &session.history.messages[2];
    assert!(matches!(assistant.role, MessageRole::Assistant));
    assert_eq!(assistant.content.len(), 2);
    assert!(matches!(
        &assistant.content[0],
        ContentBlock::Text { text } if text == "已整理可用工具共 13 个，分类如下..."
    ));
    assert!(matches!(
        &assistant.content[1],
        ContentBlock::ToolUse { name, .. } if name == "finish"
    ));
    // 无正文时才有 finish 物化 TEXT_MESSAGE 事件；本轮不发布
    let events = sink.snapshot();
    let text_events: Vec<&AgentStreamEvent> = events
        .iter()
        .filter(|e| matches!(e, AgentStreamEvent::TextStart { .. }))
        .collect();
    assert!(text_events.is_empty(), "有真实正文时不应物化 summary 事件，{text_events:?}");
}

#[tokio::test]
async fn finish物化消息发布text_message三段式事件() {
    // MockProvider 返回 finish 调用（summary = "最终答案"）
    let provider = MockProvider::new(vec![finish_use("最终答案")]);
    let registry = ToolRegistry::new();
    registry.register(Arc::new(FinishTool));

    // 用 RecordingSink 捕获事件序列
    let sink = Arc::new(RecordingSink::new());
    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        HookEngine::new(),
        None,
        sink.clone(),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "完成任务").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "最终答案"));

    // 筛选 Text 系列事件（三段式）
    let events = sink.snapshot();
    let text_events: Vec<&AgentStreamEvent> = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                AgentStreamEvent::TextStart { .. }
                    | AgentStreamEvent::TextDelta { .. }
                    | AgentStreamEvent::TextEnd { .. }
            )
        })
        .collect();

    // 1. Start / Delta / End 三段齐全
    let start_id = text_events
        .iter()
        .find_map(|e| match e {
            AgentStreamEvent::TextStart { message_id, .. } => Some(message_id.clone()),
            _ => None,
        })
        .expect("应存在 TextStart 事件");
    let (delta_id, delta) = text_events
        .iter()
        .find_map(|e| match e {
            AgentStreamEvent::TextDelta { message_id, delta } => {
                Some((message_id.clone(), delta.clone()))
            }
            _ => None,
        })
        .expect("应存在 TextDelta 事件");
    let (end_id, whole) = text_events
        .iter()
        .find_map(|e| match e {
            AgentStreamEvent::TextEnd { message_id, whole } => {
                Some((message_id.clone(), whole.clone()))
            }
            _ => None,
        })
        .expect("应存在 TextEnd 事件");

    // 2. 三者 message_id 一致（独立 messageId，三段同源）
    assert_eq!(start_id, delta_id, "TextStart / TextDelta 应共用同一 message_id");
    assert_eq!(start_id, end_id, "TextStart / TextEnd 应共用同一 message_id");

    // 3. Delta 载荷与 summary 一致
    assert_eq!(delta, "最终答案");

    // 4. End 携带完整文本（与 Delta / 落库消息同源）
    assert_eq!(whole, Some("最终答案".to_string()));

    // 5. TEXT 段位于 TOOL_CALL 系列之后（事件序：工具结果 → 物化文本）
    let tool_result_pos = events.iter().position(|e| matches!(e, AgentStreamEvent::ToolResult { .. }));
    let text_start_pos = events.iter().position(|e| matches!(e, AgentStreamEvent::TextStart { .. }));
    if let (Some(tp), Some(sp)) = (tool_result_pos, text_start_pos) {
        assert!(sp > tp, "TEXT_MESSAGE 段应位于 TOOL_CALL 系列之后");
    }
}

#[tokio::test]
async fn finish空summary跳过物化且不发事件() {
    // MockProvider 返回 finish 调用（summary = ""）
    let provider = MockProvider::new(vec![finish_use("")]);
    let registry = ToolRegistry::new();
    registry.register(Arc::new(FinishTool));

    let sink = Arc::new(RecordingSink::new());
    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        HookEngine::new(),
        None,
        sink.clone(),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "完成任务").await.unwrap();

    // 1. outcome 为 Completed 且 text 为空
    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text.is_empty()));

    // 2. 无任何 Text 系列事件（跳过物化 → 不发事件）
    let events = sink.snapshot();
    assert!(
        !events.iter().any(|e| {
            matches!(
                e,
                AgentStreamEvent::TextStart { .. }
                    | AgentStreamEvent::TextDelta { .. }
                    | AgentStreamEvent::TextEnd { .. }
            )
        }),
        "空 summary 不应发布 TEXT_MESSAGE 事件，实际事件：{events:?}"
    );

    // 3. 消息数 = 4（无物化消息，但 finish 轮 assistant(tool_use) + tool_result 保留落库）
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

    let registry = make_registry();
    registry.register(Arc::new(crate::agent::tool::builtin::control::AskUserTool));

    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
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
        ContextConfig::default(),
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
        ContextConfig::default(),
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
        ContextConfig::default(),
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

// ════════════════════════════════════════════════════════════════
// plan 03 步骤 6：上下文管理三组件集成（组装 / 截断 / 窗口裁剪）
// ════════════════════════════════════════════════════════════════

/// 长输出工具——输出远超默认阈值的文本（截断集成测试用）
struct LongOutputTool;

#[async_trait::async_trait]
impl Tool for LongOutputTool {
    fn name(&self) -> &str {
        "long_output"
    }
    fn description(&self) -> &str {
        "返回超长输出"
    }
    fn schema(&self) -> serde_json::Value {
        json!({})
    }
    async fn call(&self, _args: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::ok("test_call", "x".repeat(200))
    }
}

/// 推理观察 hook——记录每次 before_inference 时的请求历史视图（组装 / 裁剪断言用）
///
/// ContextBuilder 在 run_before_inference **之前**执行（plan 06 设计要点 2），
/// 因此本 hook 观察到的是组装 + 裁剪后的最终请求视图。
struct CaptureHistoryHook {
    /// 每次 before_inference 的 history 快照（时间序）
    snapshots: Mutex<Vec<ConversationHistory>>,
}

impl CaptureHistoryHook {
    fn new() -> Self {
        Self {
            snapshots: Mutex::new(Vec::new()),
        }
    }
    fn snapshot(&self, idx: usize) -> ConversationHistory {
        self.snapshots
            .lock()
            .unwrap()
            .get(idx)
            .cloned()
            .expect("应有对应轮次的快照")
    }
}

#[async_trait::async_trait]
impl Hook for CaptureHistoryHook {
    fn name(&self) -> &str {
        "capture_history"
    }
    fn point(&self) -> HookPoint {
        HookPoint::BeforeInference
    }
    async fn before_inference(
        &self,
        _ctx: &HookContext,
        req: &mut InferenceRequest,
    ) -> HookDecision {
        self.snapshots.lock().unwrap().push(req.history.clone());
        HookDecision::Allow
    }
}

/// 组装生效：单轮推理后请求视图首条 system 含工具清单与任务锚点
///
/// 纯内存模式（store=None）下记忆注入为空（plan 06 设计要点 6），
/// 记忆段拼接已在 `unit::context` 覆盖，此处验证 loop 内组装链路。
#[tokio::test]
async fn 上下文组装生效_system含工具清单与任务锚点() {
    let provider = MockProvider::new(vec![end_turn("你好")]);
    let capture = Arc::new(CaptureHistoryHook::new());
    let mut hooks = HookEngine::new();
    hooks.register(capture.clone());
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        hooks,
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let _ = engine.run(&mut session, "请帮我完成报表").await.unwrap();

    let snap = capture.snapshot(0);
    let sys = &snap.messages[0];
    assert!(matches!(sys.role, MessageRole::System));
    let text = match &sys.content[0] {
        crate::shared::schema::chat::ContentBlock::Text { text } => text.clone(),
        other => panic!("期望 Text block，实际 {other:?}"),
    };
    // 工具清单从注册表动态生成（注册表即真相源）
    assert!(text.contains("### echo"), "system 应含动态工具清单");
    assert!(text.contains("回显输入参数"));
    // 任务锚点取最近 user 消息
    assert!(text.contains("用户要求你完成: \"请帮我完成报表\""));
    // 纯内存模式无记忆注入
    assert!(!text.contains("## 长期记忆"));
    assert!(!text.contains("## 近期记忆"));
}

/// 截断生效：工具输出超阈值 → 注入占位符 + workspace 落盘完整内容
#[tokio::test]
async fn 工具输出截断生效_注入占位符并落盘() {
    let provider = MockProvider::new(vec![
        tool_use(vec![tc("call_long", "long_output")]),
        end_turn("完成"),
    ]);
    let registry = ToolRegistry::new();
    registry.register(Arc::new(LongOutputTool));

    // 阈值调小到 64 字节（ContextConfig 聚合配置）
    let ctx_cfg = ContextConfig {
        tool_output_max_bytes: 64,
        ..Default::default()
    };
    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ctx_cfg,
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "触发长输出").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));

    // tool_result 消息文本含占位符（截断后注入）
    let tool_msg = session
        .history
        .messages
        .iter()
        .find(|m| matches!(m.role, MessageRole::Tool))
        .expect("应有 tool_result 消息");
    let content = match &tool_msg.content[0] {
        crate::shared::schema::chat::ContentBlock::ToolResult { content, .. } => content.clone(),
        other => panic!("期望 ToolResult block，实际 {other:?}"),
    };
    assert!(content.contains("[前半部分...]"), "注入内容应含截断占位符");
    assert!(content.contains("字节已截断"));
    assert!(content.contains(".agents/tool-result-cache/long_output_"), "应含落盘相对路径");
    // half = 32：不应出现超过 half 的连续原始内容（中间部分已丢弃）
    assert!(!content.contains(&"x".repeat(40)), "不应包含中间部分内容");

    // workspace 下生成完整输出文件
    let cache_dir = session.workspace.join(".agents/tool-result-cache");
    let files: Vec<_> = std::fs::read_dir(&cache_dir)
        .unwrap_or_else(|_| panic!("应生成缓存目录：{}", cache_dir.display()))
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "应恰好生成 1 个落盘文件");
    let full = std::fs::read_to_string(&files[0]).unwrap();
    assert_eq!(full, "x".repeat(200), "落盘内容应为完整输出");
    let _ = std::fs::remove_dir_all(&session.workspace);
}

// 窗口裁剪测试已被上下文压缩测试替代（compactor 模块独立测试）

// ════════════════════════════════════════════════════════════════
// ADR-006：batch 输入边界触发（run / resume 输入边界）
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn run_首次输入开启batch1() {
    let provider = MockProvider::new(vec![end_turn("你好")]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "hi").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));

    // 首次用户输入 = batch 1，batch 内首轮
    assert_eq!(session.budget.batch, 1);
    assert_eq!(session.budget.turns, 1);
    assert_eq!(session.budget.total_turns, 1);
    // assistant 消息坐标：batch 1、turn 从 0 起
    let assistant = session
        .history
        .messages
        .iter()
        .find(|m| matches!(m.role, MessageRole::Assistant))
        .expect("应有 assistant 消息");
    assert_eq!(assistant.batch, Some(1));
    assert_eq!(assistant.turn, Some(0));
}

#[tokio::test]
async fn run_第二次输入batch递增turn归零() {
    let provider = MockProvider::new(vec![end_turn("第一轮回答"), end_turn("第二轮回答")]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let _ = engine.run(&mut session, "第一问").await.unwrap();
    assert_eq!(session.budget.batch, 1);
    assert_eq!(session.budget.turns, 1);

    let _ = engine.run(&mut session, "第二问").await.unwrap();
    // 第二次输入：batch 递增、turn 归零后重计
    assert_eq!(session.budget.batch, 2);
    assert_eq!(session.budget.turns, 1);
    assert_eq!(session.budget.total_turns, 2, "累计轮次跨 batch 单调递增");

    // 第二批 assistant 消息坐标从 (2, 0) 起
    let second_batch: Vec<_> = session
        .history
        .messages
        .iter()
        .filter(|m| m.batch == Some(2))
        .collect();
    assert!(!second_batch.is_empty(), "第二批消息应带 batch=2 坐标");
    assert_eq!(second_batch[0].turn, Some(0), "新 batch 内首轮 turn 应为 0");
}

#[tokio::test]
async fn run_空输入不触发batch() {
    let provider = MockProvider::new(vec![end_turn("ok")]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    // 非 Waiting 状态的空输入（非 resume 路径）不触发 start_batch
    let _ = engine.run(&mut session, "").await.unwrap();
    assert_eq!(session.budget.batch, 0, "空输入不触发新 batch");
    assert_eq!(session.budget.turns, 1);
}

#[tokio::test]
async fn waiting状态下空输入_不触发新batch() {
    // resume() 经 run("") 复用主流程：ADR-006 修订 2026-08-11，
    // ask_user 恢复不再触发 start_batch，batch 保持不变
    let provider = MockProvider::new(vec![end_turn("ok")]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);
    session.run_status = RunStatus::Waiting; // 模拟挂起状态

    let _ = engine.run(&mut session, "").await.unwrap();
    assert_eq!(session.budget.batch, 0, "Waiting 空输入不应触发新 batch");
    assert_eq!(session.budget.turns, 1);
}

#[tokio::test]
async fn budget_exhausted_返回batch内轮次() {
    // max_turns=2：batch 内第 2 轮后熔断（ADR-006 修订熔断基准为 batch 内配额）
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
        ContextConfig::default(),
    );
    let mut session = make_session(2);

    let outcome = engine.run(&mut session, "loop").await.unwrap();
    match outcome {
        LoopOutcome::BudgetExhausted { turns, .. } => {
            assert_eq!(turns, 2, "返回的 turns 应为 batch 内相对轮次");
        }
        other => panic!("期望 BudgetExhausted，实际 {other:?}"),
    }
    assert_eq!(session.budget.batch, 1);
    assert_eq!(session.budget.total_turns, 2);
}

// ════════════════════════════════════════════════════════════════
// ADR-006：resume 恢复开启新 batch（活体 PostgreSQL，#[ignore]）
// ════════════════════════════════════════════════════════════════

use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::agent::store::ConversationContext;
use crate::agent::tool::builtin::control::AskUserTool;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::models::agent::tool_execution;
use crate::shared::models::chat::{conversation, message};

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
        title: Set("resume batch 冒烟-临时会话".into()),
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
    let _ = crate::shared::models::agent::run_snapshot::Entity::delete_many()
        .filter(crate::shared::models::agent::run_snapshot::Column::ConversationId.eq(conv_id))
        .exec(db)
        .await;
    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(conv_id))
        .exec(db)
        .await;
}

/// 构造带 ask_user 注册的 registry。
fn make_registry_with_ask_user() -> ToolRegistry {
    let registry = make_registry();
    registry.register(Arc::new(AskUserTool));
    registry
}

/// 构造持久化会话（与 ConversationContext 同 conversation）。
fn make_persistent_session(config: SessionConfig, conv_id: i64) -> Session {
    Session::new(config, conv_id, 0, 1)
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn resume_用户回复开启新batch_replay从0起() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;

    // 第一段：ask_user 挂起 → waiting 快照（batch 1）
    let ctx1 = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");
    let provider1 = MockProvider::new(vec![tool_use(vec![ToolCall {
        id: "call_ask".into(),
        name: "ask_user".into(),
        args: json!({"question": "请提供用户名"}),
    }])]);
    let engine1 = LoopEngine::new(
        Box::new(provider1),
        make_registry_with_ask_user(),
        HookEngine::new(),
        Some(ctx1),
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session1 = make_persistent_session(
        SessionConfig {
            max_turns: 10,
            max_cost_cny: 1.0,
            ..Default::default()
        },
        conv_id,
    );
    let outcome1 = engine1.run(&mut session1, "需要决策").await.unwrap();
    assert!(matches!(outcome1, LoopOutcome::Suspended { .. }));
    assert_eq!(session1.budget.batch, 1, "首次输入 = batch 1");

    // 第二段：提交 use_result 决策恢复 → 新 batch 开启，replay 从 0 起
    let ctx2 = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");
    let provider2 = MockProvider::new(vec![end_turn("收到，继续执行")]);
    let engine2 = LoopEngine::new(
        Box::new(provider2),
        make_registry_with_ask_user(),
        HookEngine::new(),
        Some(ctx2),
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session2 = make_persistent_session(
        SessionConfig {
            max_turns: 10,
            max_cost_cny: 1.0,
            ..Default::default()
        },
        conv_id,
    );
    let outcome2 = engine2
        .resume(
            &mut session2,
            &[ResumeDecision {
                tool_use_id: "call_ask".into(),
                action: ResumeAction::Resume,
                mode: ResumeMode::UseResult,
                value: Some(json!("用户名是 Alice")),
            }],
        )
        .await
        .expect("resume 失败");
    assert!(matches!(outcome2, LoopOutcome::Completed { .. }));

    // 用户回复 = 新输入：batch 从 1 → 2；replay 轮次在新 batch 内从 0 起
    assert_eq!(session2.budget.batch, 2, "resume 应开启新 batch");
    assert_eq!(session2.budget.turns, 1, "新 batch 内已执行 1 轮（replay + 推理）");
    let replay_msg = session2
        .history
        .messages
        .iter()
        .find(|m| matches!(m.role, MessageRole::Tool))
        .expect("应有 replay 的 tool_result 消息");
    assert_eq!(replay_msg.batch, Some(2), "replay 消息应落在新 batch");
    assert_eq!(replay_msg.turn, Some(0), "replay 轮次应从 0 起");

    cleanup(&db, conv_id).await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL，手动运行"]
async fn resume_部分挂起replay坐标正确() {
    let cfg = load_config();
    let db = connector::connect(&cfg.database)
        .await
        .expect("数据库连接失败");
    let conv_id = insert_test_conversation(&db).await;

    // 第一段：两个 ask_user 挂起 → waiting 快照（batch 1）
    let ctx1 = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");
    let provider1 = MockProvider::new(vec![tool_use(vec![
        ToolCall {
            id: "call_ask_a".into(),
            name: "ask_user".into(),
            args: json!({"question": "问题 A"}),
        },
        ToolCall {
            id: "call_ask_b".into(),
            name: "ask_user".into(),
            args: json!({"question": "问题 B"}),
        },
    ])]);
    let engine1 = LoopEngine::new(
        Box::new(provider1),
        make_registry_with_ask_user(),
        HookEngine::new(),
        Some(ctx1),
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session1 = make_persistent_session(
        SessionConfig {
            max_turns: 10,
            max_cost_cny: 1.0,
            ..Default::default()
        },
        conv_id,
    );
    let outcome1 = engine1.run(&mut session1, "需要两个决策").await.unwrap();
    assert!(matches!(outcome1, LoopOutcome::Suspended { .. }));

    // 第二段：仅提交 A 的决策 → 部分恢复（B 保持挂起）
    let ctx2 = ConversationContext::new(db.clone(), conv_id)
        .await
        .expect("ConversationContext::new 失败");
    let provider2 = MockProvider::new(vec![end_turn("继续")]);
    let engine2 = LoopEngine::new(
        Box::new(provider2),
        make_registry_with_ask_user(),
        HookEngine::new(),
        Some(ctx2),
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session2 = make_persistent_session(
        SessionConfig {
            max_turns: 10,
            max_cost_cny: 1.0,
            ..Default::default()
        },
        conv_id,
    );
    let outcome2 = engine2
        .resume(
            &mut session2,
            &[ResumeDecision {
                tool_use_id: "call_ask_a".into(),
                action: ResumeAction::Resume,
                mode: ResumeMode::UseResult,
                value: Some(json!("A 的答案")),
            }],
        )
        .await
        .expect("resume 失败");

    // 部分恢复：B 仍挂起 → 返回 Suspended
    assert!(matches!(outcome2, LoopOutcome::Suspended { .. }));
    assert_eq!(session2.budget.batch, 2, "resume 应开启新 batch");
    assert_eq!(session2.suspended_calls.len(), 1, "B 应保持挂起");

    // 已解决调用 A 的 replay 消息落在新 batch（turn 0）
    let replay_a = session2
        .history
        .messages
        .iter()
        .find(|m| matches!(m.role, MessageRole::Tool))
        .expect("应有 A 的 replay tool_result 消息");
    assert_eq!(replay_a.batch, Some(2), "已解决调用的 replay 应落在新 batch");
    assert_eq!(replay_a.turn, Some(0));

    cleanup(&db, conv_id).await;
}

// ════════════════════════════════════════════════════════════════
// ADR-028：write_file 完整成功后产物三动作（单发事件 + artifact 消息 + paths 收集）
// ════════════════════════════════════════════════════════════════

/// 构造带 path 参数的 write_file 工具调用
fn write_call(id: &str, path: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "write_file".into(),
        args: json!({ "path": path, "content": "x" }),
    }
}

/// 从事件流中筛选单发产物事件（Custom artifact-file-written），返回其 path 列表
fn artifact_events(events: &[AgentStreamEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentStreamEvent::Custom {
                source,
                event_type,
                payload,
            } if source == "artifact" && event_type == "artifact-file-written" => {
                payload.get("path").and_then(|v| v.as_str()).map(String::from)
            }
            _ => None,
        })
        .collect()
}

/// 从事件流中筛选单发产物事件，返回 (path, suffix, size) 元组
fn artifact_event_meta(events: &[AgentStreamEvent]) -> Vec<(String, String, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentStreamEvent::Custom {
                source,
                event_type,
                payload,
            } if source == "artifact" && event_type == "artifact-file-written" => {
                let path = payload.get("path").and_then(|v| v.as_str())?.to_string();
                let suffix = payload.get("suffix").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let size = payload.get("size").and_then(|v| v.as_str()).unwrap_or("").to_string();
                Some((path, suffix, size))
            }
            _ => None,
        })
        .collect()
}

/// 从 session.history 中筛选 assistant artifact 消息，返回 path 列表
fn artifact_messages(history: &ConversationHistory) -> Vec<(String, Option<i32>, Option<i32>)> {
    history
        .messages
        .iter()
        .filter_map(|m| match &m.content[..] {
            [crate::shared::schema::chat::ContentBlock::Artifact { path, .. }]
                if matches!(m.role, MessageRole::Assistant) =>
            {
                Some((path.clone(), m.batch, m.turn))
            }
            _ => None,
        })
        .collect()
}

/// 从 session.history 中筛选 assistant artifact 消息，返回 (path, suffix, size) 元组
fn artifact_message_meta(
    history: &ConversationHistory,
) -> Vec<(String, String, String)> {
    history
        .messages
        .iter()
        .filter_map(|m| match &m.content[..] {
            [crate::shared::schema::chat::ContentBlock::Artifact {
                path,
                suffix,
                size,
            }] if matches!(m.role, MessageRole::Assistant) => {
                Some((path.clone(), suffix.clone(), size.clone()))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn write_file成功触发产物三动作() {
    // 一轮 write_file（path=data.json）→ EndTurn
    let provider = MockProvider::new(vec![
        tool_use(vec![write_call("call_w", "data.json")]),
        end_turn("完成"),
    ]);
    let sink = Arc::new(RecordingSink::new());
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        sink.clone(),
        ContextConfig::default(),
    );
    let mut session = make_session(50);
    session.ensure_workspace().await.unwrap();

    let outcome = engine.run(&mut session, "写文件").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));

    // ① 单发事件恰好一条，payload 含 path + suffix + size（非三段式）
    let paths = artifact_events(&sink.snapshot());
    assert_eq!(paths, vec!["data.json".to_string()], "应恰好发一条单发产物事件");
    // 事件携带文件类型后缀与智能单位大小（write_call content = "x" → 1 字节）
    assert_eq!(
        artifact_event_meta(&sink.snapshot()),
        vec![("data.json".to_string(), "json".to_string(), "1B".to_string())],
        "事件应携带 suffix/size 元数据"
    );

    // ② session.history 含 assistant artifact 消息，坐标 = (batch=1, batch 末 turn)
    let arts = artifact_messages(&session.history);
    assert_eq!(arts.len(), 1, "应恰好一条 artifact 消息");
    assert_eq!(arts[0].0, "data.json");
    assert_eq!(arts[0].1, Some(1), "artifact 消息 batch 坐标应为 1");
    assert_eq!(arts[0].2, Some(1), "walker 坐标取 batch 末轮（turns-1）");
    // 消息块与事件同源：suffix/size 一致
    assert_eq!(
        artifact_message_meta(&session.history),
        vec![("data.json".to_string(), "json".to_string(), "1B".to_string())],
        "artifact 消息应携带 suffix/size 元数据"
    );
}

#[tokio::test]
async fn write_file失败不登记产物() {
    let provider = MockProvider::new(vec![
        tool_use(vec![write_call("call_w", "data.json")]),
        end_turn("了解"),
    ]);
    let registry = ToolRegistry::new();
    registry.register(Arc::new(FailingWriteTool));
    let sink = Arc::new(RecordingSink::new());
    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        HookEngine::new(),
        None,
        sink.clone(),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "写文件").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));

    // is_error 结果 → 不触发任何产物动作
    assert!(artifact_events(&sink.snapshot()).is_empty(), "失败不应发产物事件");
    assert!(artifact_messages(&session.history).is_empty(), "失败不应有 artifact 消息");
}

#[tokio::test]
async fn write_file被拦截不登记产物() {
    let provider = MockProvider::new(vec![
        tool_use(vec![write_call("call_w", "data.json")]),
        end_turn("被拦截后继续"),
    ]);
    let mut hooks = HookEngine::new();
    hooks.register(Arc::new(DenyAllHook));
    let sink = Arc::new(RecordingSink::new());
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        hooks,
        None,
        sink.clone(),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "写文件").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));

    // Hook Deny → 工具未执行（is_error）→ 不登记产物
    assert!(artifact_events(&sink.snapshot()).is_empty(), "拦截不应发产物事件");
    assert!(artifact_messages(&session.history).is_empty(), "拦截不应有 artifact 消息");
}

#[tokio::test]
async fn write_file绝对路径归一再登记() {
    let sink = Arc::new(RecordingSink::new());
    let mut session = make_session(50);
    // ensure_workspace 后 workspace 为规范化绝对路径
    session.ensure_workspace().await.unwrap();
    let abs_path = session.workspace.join("data.json").to_string_lossy().into_owned();

    let provider = MockProvider::new(vec![
        tool_use(vec![write_call("call_w", &abs_path)]),
        end_turn("完成"),
    ]);
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        sink.clone(),
        ContextConfig::default(),
    );

    let outcome = engine.run(&mut session, "写文件").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));

    // 绝对路径归一为相对路径后登记（事件与 artifact 消息存的都是相对路径，ADR-028 Q3）
    let paths = artifact_events(&sink.snapshot());
    assert_eq!(paths, vec!["data.json".to_string()], "绝对路径应归一为 data.json");
    let arts = artifact_messages(&session.history);
    assert_eq!(arts.len(), 1);
    assert_eq!(arts[0].0, "data.json");
}

#[tokio::test]
async fn 一轮多次write_file各自登记() {
    // 同一轮两个 write_file（不同路径）→ 各自登记、顺序一致
    let provider = MockProvider::new(vec![
        tool_use(vec![write_call("call_1", "a.json"), write_call("call_2", "sub/b.html")]),
        end_turn("完成"),
    ]);
    let sink = Arc::new(RecordingSink::new());
    let engine = LoopEngine::new(
        Box::new(provider),
        make_registry(),
        HookEngine::new(),
        None,
        sink.clone(),
        ContextConfig::default(),
    );
    let mut session = make_session(50);
    session.ensure_workspace().await.unwrap();

    let outcome = engine.run(&mut session, "写两个文件").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));

    // 两条单发事件、顺序 = 执行顺序
    let paths = artifact_events(&sink.snapshot());
    assert_eq!(
        paths,
        vec!["a.json".to_string(), "sub/b.html".to_string()],
        "多次 write_file 应各自登记且顺序一致"
    );
    // 事件元数据：各自后缀 + 大小（content = "x" → 1 字节）
    assert_eq!(
        artifact_event_meta(&sink.snapshot()),
        vec![
            ("a.json".to_string(), "json".to_string(), "1B".to_string()),
            ("sub/b.html".to_string(), "html".to_string(), "1B".to_string()),
        ],
        "多次 write_file 事件应携带各自 suffix/size"
    );
    // 两条 artifact 消息
    let arts = artifact_messages(&session.history);
    assert_eq!(arts.len(), 2);
    assert_eq!(arts[0].0, "a.json");
    assert_eq!(arts[1].0, "sub/b.html");
    // 消息元数据与事件同源
    assert_eq!(
        artifact_message_meta(&session.history),
        vec![
            ("a.json".to_string(), "json".to_string(), "1B".to_string()),
            ("sub/b.html".to_string(), "html".to_string(), "1B".to_string()),
        ]
    );
}

// ════════════════════════════════════════════════════════════════
// batch 末 workspace walker（ADR-028 决策 5 修订：解耦 write_file 绑定）
// ════════════════════════════════════════════════════════════════

/// 非 write_file 的落盘工具——验证 walker 不依赖 write_file 绑定也能发现产物
struct CustomWriterTool;

#[async_trait::async_trait]
impl Tool for CustomWriterTool {
    fn name(&self) -> &str {
        "custom_writer"
    }
    fn description(&self) -> &str {
        "自定义落盘"
    }
    fn schema(&self) -> serde_json::Value {
        json!({"type": "object", "properties": {}})
    }
    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let path = args["path"].as_str().unwrap_or("out.json");
        let content = args["content"].as_str().unwrap_or("");
        if let Some(full) = crate::shared::schema::artifact::resolve_workspace_path(&ctx.workspace, path) {
            let _ = tokio::fs::write(&full, content).await;
            ToolResult::ok(&ctx.session_id, "写入成功")
        } else {
            ToolResult::error(&ctx.session_id, "路径越界")
        }
    }
}

/// 从事件流中筛选覆盖更新产物事件（Custom artifact-updated）
fn artifact_updated_events(events: &[AgentStreamEvent]) -> Vec<(String, String, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentStreamEvent::Custom {
                source,
                event_type,
                payload,
            } if source == "artifact" && event_type == "artifact-updated" => {
                let path = payload.get("path").and_then(|v| v.as_str())?.to_string();
                let suffix = payload.get("suffix").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let size = payload.get("size").and_then(|v| v.as_str()).unwrap_or("").to_string();
                Some((path, suffix, size))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn 非write_file工具落盘_walker统一扫描派发() {
    // custom_writer（无任何产物绑定）写入 report.md → batch 结束 walker 派发产物事件/消息
    let provider = MockProvider::new(vec![
        tool_use(vec![ToolCall {
            id: "call_c".into(),
            name: "custom_writer".into(),
            args: json!({ "path": "report.md", "content": "x" }),
        }]),
        end_turn("完成"),
    ]);
    let registry = ToolRegistry::new();
    registry.register(Arc::new(CustomWriterTool));
    let sink = Arc::new(RecordingSink::new());
    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        HookEngine::new(),
        None,
        sink.clone(),
        ContextConfig::default(),
    );
    let mut session = make_session(50);
    session.ensure_workspace().await.unwrap();

    let outcome = engine.run(&mut session, "生成报告").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));

    // 不依赖 write_file 绑定，walker 扫描到 report.md → 一条 artifact-file-written + 一条消息
    assert_eq!(
        artifact_events(&sink.snapshot()),
        vec!["report.md".to_string()],
        "非 write_file 工具落盘也应被 walker 捕捉"
    );
    assert_eq!(artifact_messages(&session.history).len(), 1);
}

#[tokio::test]
async fn walker_文件size变化_发更新事件() {
    // 同一 engine+session 两批：先登记 rpt.md（5B），再改内容（11B）→ 第二批发 artifact-updated
    let provider = MockProvider::new(vec![end_turn("批1"), end_turn("批2")]);
    let sink = Arc::new(RecordingSink::new());
    let engine = LoopEngine::new(
        Box::new(provider),
        ToolRegistry::new(),
        HookEngine::new(),
        None,
        sink.clone(),
        ContextConfig::default(),
    );
    let mut session = make_session(50);
    session.ensure_workspace().await.unwrap();
    tokio::fs::write(session.workspace.join("rpt.md"), "hello").await.unwrap();

    let o1 = engine.run(&mut session, "批1").await.unwrap();
    assert!(matches!(o1, LoopOutcome::Completed { .. }));
    assert_eq!(artifact_events(&sink.snapshot()), vec!["rpt.md".to_string()], "首批登记为新增");

    // 改写同一文件（5B → 11B），第二批 → artifact-updated + 新增一条消息
    tokio::fs::write(session.workspace.join("rpt.md"), "hello world").await.unwrap();
    let o2 = engine.run(&mut session, "批2").await.unwrap();
    assert!(matches!(o2, LoopOutcome::Completed { .. }));

    assert_eq!(
        artifact_updated_events(&sink.snapshot()),
        vec![("rpt.md".to_string(), "md".to_string(), "11B".to_string())],
        "size 变化应发 artifact-updated 覆盖事件"
    );
    // 首批 1 条 + 第二批 1 条 = 2 条 artifact 消息（更新也发消息）
    assert_eq!(artifact_messages(&session.history).len(), 2);
}

#[tokio::test]
async fn walker_排除agents与非白名单() {
    let sink = Arc::new(RecordingSink::new());
    let engine = LoopEngine::new(
        Box::new(MockProvider::new(vec![end_turn("完成")])),
        ToolRegistry::new(),
        HookEngine::new(),
        None,
        sink.clone(),
        ContextConfig::default(),
    );
    let mut session = make_session(50);
    session.ensure_workspace().await.unwrap();
    // .agents 内的白名单 md → 排除；非白名单 txt → 排除；白名单 json → 收录；
    // uploads/ 下的白名单 md → 排除（用户上传材料非产物，ADR-053）
    tokio::fs::create_dir_all(session.workspace.join(".agents/skills/x")).await.unwrap();
    tokio::fs::write(session.workspace.join(".agents/skills/x/note.md"), "skill").await.unwrap();
    tokio::fs::create_dir_all(session.workspace.join("uploads")).await.unwrap();
    tokio::fs::write(session.workspace.join("uploads/uploaded.md"), "input").await.unwrap();
    tokio::fs::write(session.workspace.join("notes.txt"), "plain").await.unwrap();
    tokio::fs::write(session.workspace.join("out.json"), "{}").await.unwrap();

    let outcome = engine.run(&mut session, "扫描").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));

    assert_eq!(
        artifact_events(&sink.snapshot()),
        vec!["out.json".to_string()],
        "应排除 .agents 内部、uploads/ 与非白名单文件"
    );
}

// ADR-025：协作式停止（Stopped 收口路径）
// ════════════════════════════════════════════════════════════════

/// 构造装配了 RunCancel 的 LoopEngine（取消令牌可注入）
///
/// 用懒连接池（不实际连接 Redis）——入口消费失败 fail-open（设计要点 4），
/// 测试仅依赖进程内令牌语义。
fn make_cancellable_engine(
    provider: Box<dyn LlmProvider>,
    registry: ToolRegistry,
    sink: Arc<dyn StreamEventSink>,
) -> (LoopEngine, Arc<crate::agent::cancel::RunCancel>) {
    let cfg = deadpool_redis::Config::from_url("redis://127.0.0.1:6379/15");
    let pool = cfg
        .create_pool(Some(deadpool_redis::Runtime::Tokio1))
        .expect("创建测试池失败");
    let cancel = Arc::new(crate::agent::cancel::RunCancel::new(pool, 1));
    let mut engine = LoopEngine::new(provider, registry, HookEngine::new(), None, sink, ContextConfig::default());
    engine.enable_cancel(cancel.clone());
    (engine, cancel)
}

/// 令牌预置型 Provider——chat_stream_cancellable 调用时置位令牌并返回部分响应
///
/// 模拟 chunk 级 break：流式消费循环内检测到令牌 → 提前返回部分输出
/// （stop_reason = Other("cancelled") + 部分文本；工具调用已丢弃为空）。
struct PartialCancelProvider {
    /// 返回的部分文本
    partial: String,
    /// 是否在调用时置位令牌（模拟 watcher 在推理期间置位）
    set_token: bool,
}

#[async_trait::async_trait]
impl LlmProvider for PartialCancelProvider {
    async fn chat(
        &self,
        _history: &ConversationHistory,
        _tools: &[crate::agent::tool::ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        Ok(end_turn("fallback"))
    }

    async fn chat_stream_cancellable(
        &self,
        _history: &ConversationHistory,
        _tools: &[crate::agent::tool::ToolSpec],
        _sink: &dyn StreamEventSink,
        cancel: Option<&AtomicBool>,
    ) -> anyhow::Result<ProviderResponse> {
        if self.set_token {
            if let Some(c) = cancel {
                c.store(true, Ordering::Relaxed);
            }
        }
        Ok(ProviderResponse {
            stop_reason: StopReason::Other("cancelled".into()),
            text: Some(self.partial.clone()),
            tool_calls: vec![],
            reasoning: None,
                model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    })
    }
}

#[tokio::test]
async fn 轮头安全点_令牌置位返回stopped() {
    // 令牌预置 → 首轮 REASON 前收口（空消息收口，partial = None）
    let (engine, cancel) = make_cancellable_engine(
        Box::new(MockProvider::new(vec![end_turn("不应到达")])),
        make_registry(),
        Arc::new(NoopSink),
    );
    // 预置令牌模拟「停止已到达」（watcher 已置位或入口消费后新 stop）
    cancel.token().store(true, Ordering::Relaxed);
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "本次输入").await.unwrap();

    // 断言：Stopped { partial: None }（轮头停无本轮内容）
    assert!(matches!(outcome, LoopOutcome::Stopped { partial: None }));
    // 首轮用户输入已随 stopped 收口保留（设计要点 6：用户消息不能丢）——
    // 纯内存模式无 DB 落盘，以 session 历史断言（持久化落盘归集成冒烟）
    let user_msgs: Vec<_> = session
        .history
        .messages
        .iter()
        .filter(|m| matches!(m.role, MessageRole::User))
        .collect();
    assert_eq!(user_msgs.len(), 1, "用户输入消息不能丢");
    let text = match &user_msgs[0].content[0] {
        ContentBlock::Text { text } => text.clone(),
        other => panic!("期望 Text block，实际 {other:?}"),
    };
    assert_eq!(text, "本次输入");
    // 无 assistant 消息（轮头停未产生内容）
    assert!(
        !session
            .history
            .messages
            .iter()
            .any(|m| matches!(m.role, MessageRole::Assistant)),
        "轮头停不应产生 assistant 消息"
    );
}

#[tokio::test]
async fn 推理后安全点_部分文本按消息格式落盘() {
    // Mock 的 chat_stream_cancellable 调用时置位令牌并返回部分响应
    // → run_inner 推理后安全点收口：部分文本按消息格式组装（content 非空）
    let (engine, _cancel) = make_cancellable_engine(
        Box::new(PartialCancelProvider {
            partial: "部分回答".into(),
            set_token: true,
        }),
        make_registry(),
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "触发停止").await.unwrap();

    // 断言：Stopped { partial: Some("部分回答") }
    match outcome {
        LoopOutcome::Stopped { partial } => {
            assert_eq!(partial.as_deref(), Some("部分回答"));
        }
        other => panic!("应返回 Stopped，实际 {other:?}"),
    }
    // 部分文本按消息格式落盘（content 非空——禁止经 to_message() 组装出空 content）
    let assistant = session
        .history
        .messages
        .iter()
        .find(|m| matches!(m.role, MessageRole::Assistant))
        .expect("应有 assistant 消息承载部分文本");
    assert!(!assistant.content.is_empty(), "content 必须非空（MUST）");
    assert!(matches!(
        &assistant.content[..],
        [ContentBlock::Text { text }] if text == "部分回答"
    ));
    // 坐标正确（batch 1 / turn 0）
    assert_eq!(assistant.batch, Some(1));
    assert_eq!(assistant.turn, Some(0));
}

#[tokio::test]
async fn 推理后安全点_无内容不落空消息() {
    // break 时无任何内容（空文本 + 空工具调用）→ delta 为空 → 不产生空消息（MUST）
    let (engine, _cancel) = make_cancellable_engine(
        Box::new(PartialCancelProvider {
            partial: String::new(),
            set_token: true,
        }),
        make_registry(),
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "触发停止").await.unwrap();

    // 仍返回 Stopped（停止语义不因无内容而变）
    assert!(matches!(outcome, LoopOutcome::Stopped { .. }));
    // 消息表 0 条新增 assistant（无空消息污染）
    assert!(
        !session
            .history
            .messages
            .iter()
            .any(|m| matches!(m.role, MessageRole::Assistant)),
        "无内容收口不应产生空 assistant 消息"
    );
    // 用户消息仍保留
    assert!(
        session
            .history
            .messages
            .iter()
            .any(|m| matches!(m.role, MessageRole::User)),
        "用户输入消息不能丢"
    );
}

#[tokio::test]
async fn 停止收口_终态事件为run_finished_stopped() {
    // 用捕获型 sink 收集事件：断言 StreamStart 后出现 StreamEnd { stop_reason: "stopped" }
    let sink = Arc::new(RecordingSink::new());
    let (engine, cancel) = make_cancellable_engine(
        Box::new(MockProvider::new(vec![end_turn("不应到达")])),
        make_registry(),
        sink.clone(),
    );
    cancel.token().store(true, Ordering::Relaxed);
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "hi").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Stopped { .. }));

    let events = sink.snapshot();
    // 事件序列：StreamStart（run() 发）→ ... → StreamEnd(stopped)（run_core 终态块补发）
    assert!(
        matches!(events.first(), Some(AgentStreamEvent::StreamStart)),
        "RUN_STARTED 应是流首事件"
    );
    let end = events.iter().find_map(|e| match e {
        AgentStreamEvent::StreamEnd { stop_reason } => Some(stop_reason.as_str()),
        _ => None,
    });
    assert_eq!(end, Some("stopped"), "终态事件 stop_reason 应为 stopped");
}

#[tokio::test]
async fn 推理后安全点_优先于空响应防御() {
    // 推理后令牌置位时：不走空响应 Completed 路径——取消优先于空响应防御
    // （Provider 返回空响应 + 置位令牌 → 必须 Stopped 而非 Completed）
    let (engine, _cancel) = make_cancellable_engine(
        Box::new(PartialCancelProvider {
            partial: String::new(),
            set_token: true,
        }),
        make_registry(),
        Arc::new(NoopSink),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "空响应").await.unwrap();
    assert!(
        matches!(outcome, LoopOutcome::Stopped { .. }),
        "取消优先于空响应防御，实际：{outcome:?}"
    );
}

#[tokio::test]
async fn 未装配cancel_行为与既有一致() {
    // 纯内存模式（cancel = None）：安全点短路为 false，行为与 ADR-025 前一致
    let engine = LoopEngine::new(
        Box::new(MockProvider::new(vec![end_turn("你好")])),
        make_registry(),
        HookEngine::new(),
        None,
        Arc::new(NoopSink),
        ContextConfig::default(),
    );
    let mut session = make_session(50);

    let outcome = engine.run(&mut session, "hi").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { ref text } if text == "你好"));
    assert_eq!(session.history.messages.len(), 3);
}
