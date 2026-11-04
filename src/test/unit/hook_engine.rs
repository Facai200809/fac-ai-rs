//! Hook 引擎（步骤 3）单元测试。
//!
//! 聚焦纯逻辑：
//! - `HookEngine` 决策合并（Allow / Deny / Modify / 链式传递 / point 过滤）
//! - `DoomLoopHook` 死循环检测（阈值触发、参数区分、session 隔离、滑动窗口淘汰）
//! - Hook trait 默认行为
//! - `AuditHook` 决策与拦截点

// 测试函数名含英文术语（Allow/Deny/Modify/Hook 等），允许 non_snake_case
#![allow(non_snake_case)]

use crate::agent::hook::{
    AuditHook, DoomLoopHook, Hook, HookContext, HookDecision, HookEngine, HookPoint,
    InferenceRequest,
};
use crate::agent::provider::{ProviderResponse, StopReason};
use crate::shared::schema::chat::{ConversationHistory, Message, ToolCall, ToolResult};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

// ── mock hooks ───────────────────────────────────────────

/// 总是放行的 hook
struct AllowHook;

#[async_trait::async_trait]
impl Hook for AllowHook {
    fn name(&self) -> &str {
        "allow"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
    async fn pre_tool_use(&self, _call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        HookDecision::Allow
    }
}

/// 总是拦截的 hook
struct DenyHook {
    reason: &'static str,
}

#[async_trait::async_trait]
impl Hook for DenyHook {
    fn name(&self) -> &str {
        "deny"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
    async fn pre_tool_use(&self, _call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        HookDecision::Deny {
            reason: self.reason.into(),
        }
    }
}

/// 总是修改参数的 hook——给参数加上 modified_by 标记
struct ModifyHook {
    tag: &'static str,
}

#[async_trait::async_trait]
impl Hook for ModifyHook {
    fn name(&self) -> &str {
        "modify"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
    async fn pre_tool_use(&self, call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        let mut new_args = call.args.clone();
        if let Some(obj) = new_args.as_object_mut() {
            obj.insert("modified_by".into(), json!(self.tag));
        }
        HookDecision::Modify { new_args }
    }
}

/// 记录 post_tool_use 是否被调用
struct RecordingPostHook {
    called: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl Hook for RecordingPostHook {
    fn name(&self) -> &str {
        "recording_post"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PostToolUse
    }
    async fn post_tool_use(&self, _call: &ToolCall, _result: &ToolResult, _ctx: &HookContext) {
        self.called.store(true, Ordering::SeqCst);
    }
}

/// 记录 pre_tool_use 是否被调用
struct RecordingPreHook {
    called: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl Hook for RecordingPreHook {
    fn name(&self) -> &str {
        "recording_pre"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
    async fn pre_tool_use(&self, _call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        self.called.store(true, Ordering::SeqCst);
        HookDecision::Allow
    }
}

// ── fixture ──────────────────────────────────────────────

fn mock_call(name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        id: "call_1".into(),
        name: name.into(),
        args,
    }
}

fn mock_ctx() -> HookContext {
    HookContext {
        session_id: "s1".into(),
        conversation_id: Some(1),
        batch: 0,
        turn: 1,
    }
}

// ── 空引擎 ───────────────────────────────────────────────

#[tokio::test]
async fn 空引擎_pre_tool_use返回Allow() {
    let engine = HookEngine::new();
    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Allow));
}

#[tokio::test]
async fn 空引擎_post_tool_use无异常() {
    let engine = HookEngine::new();
    let call = mock_call("echo", json!({}));
    let result = ToolResult::ok("call_1", "ok");
    engine.post_tool_use(&call, &result, &mock_ctx()).await;
}

// ── 决策合并 ─────────────────────────────────────────────

#[tokio::test]
async fn 全部Allow_返回Allow() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(AllowHook));
    engine.register(Arc::new(AllowHook));
    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Allow));
}

#[tokio::test]
async fn 任一Deny_返回Deny且取第一个reason() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(DenyHook {
        reason: "第一拒绝",
    }));
    engine.register(Arc::new(DenyHook {
        reason: "第二拒绝",
    }));
    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    match decision {
        HookDecision::Deny { reason } => assert_eq!(reason, "第一拒绝"),
        _ => panic!("应为 Deny"),
    }
}

#[tokio::test]
async fn 任一Modify_返回最终Modify() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(AllowHook));
    engine.register(Arc::new(ModifyHook { tag: "m1" }));
    let call = mock_call("echo", json!({"x": 1}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    match decision {
        HookDecision::Modify { new_args } => {
            assert_eq!(new_args["modified_by"], "m1");
            assert_eq!(new_args["x"], 1);
        }
        _ => panic!("应为 Modify"),
    }
}

#[tokio::test]
async fn Deny优先级高于Modify() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(ModifyHook { tag: "m1" }));
    engine.register(Arc::new(DenyHook { reason: "拒绝" }));
    let call = mock_call("echo", json!({"x": 1}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Deny { reason } if reason == "拒绝"));
}

#[tokio::test]
async fn 链式Modify_参数逐层传递() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(ModifyHook { tag: "m1" }));
    engine.register(Arc::new(ModifyHook { tag: "m2" }));
    let call = mock_call("echo", json!({"x": 1}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    match decision {
        HookDecision::Modify { new_args } => {
            // 第二个 Modify 覆盖 modified_by，但 x 保留
            assert_eq!(new_args["modified_by"], "m2");
            assert_eq!(new_args["x"], 1);
        }
        _ => panic!("应为 Modify"),
    }
}

#[tokio::test]
async fn Modify后遇到Deny_仍返回Deny() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(ModifyHook { tag: "m1" }));
    engine.register(Arc::new(DenyHook { reason: "拒绝" }));
    engine.register(Arc::new(AllowHook));
    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Deny { .. }));
}

// ── PostToolUse / PreToolUse point 过滤 ─────────────────

#[tokio::test]
async fn post_tool_use只调用PostToolUse的hook() {
    let post_called = Arc::new(AtomicBool::new(false));
    let pre_called = Arc::new(AtomicBool::new(false));

    let mut engine = HookEngine::new();
    engine.register(Arc::new(RecordingPostHook {
        called: post_called.clone(),
    }));
    engine.register(Arc::new(RecordingPreHook {
        called: pre_called.clone(),
    }));

    let call = mock_call("echo", json!({}));
    let result = ToolResult::ok("call_1", "ok");
    engine.post_tool_use(&call, &result, &mock_ctx()).await;

    assert!(
        post_called.load(Ordering::SeqCst),
        "PostToolUse hook 应被调用"
    );
    assert!(
        !pre_called.load(Ordering::SeqCst),
        "PreToolUse hook 不应在 post 中被调用"
    );
}

#[tokio::test]
async fn pre_tool_use只调用PreToolUse的hook() {
    let post_called = Arc::new(AtomicBool::new(false));
    let pre_called = Arc::new(AtomicBool::new(false));

    let mut engine = HookEngine::new();
    engine.register(Arc::new(RecordingPostHook {
        called: post_called.clone(),
    }));
    engine.register(Arc::new(RecordingPreHook {
        called: pre_called.clone(),
    }));

    let call = mock_call("echo", json!({}));
    engine.pre_tool_use(&call, &mock_ctx()).await;

    assert!(
        pre_called.load(Ordering::SeqCst),
        "PreToolUse hook 应被调用"
    );
    assert!(
        !post_called.load(Ordering::SeqCst),
        "PostToolUse hook 不应在 pre 中被调用"
    );
}

// ── Hook trait 默认行为 ──────────────────────────────────

/// 不覆盖 pre_tool_use / post_tool_use，验证默认行为
struct EmptyHook;

#[async_trait::async_trait]
impl Hook for EmptyHook {
    fn name(&self) -> &str {
        "empty"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
}

#[tokio::test]
async fn 未实现的pre_tool_use默认返回Allow() {
    let hook = EmptyHook;
    let call = mock_call("echo", json!({}));
    let decision = hook.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Allow));
}

#[tokio::test]
async fn 未实现的post_tool_use默认空操作() {
    let hook = EmptyHook;
    let call = mock_call("echo", json!({}));
    let result = ToolResult::ok("call_1", "ok");
    hook.post_tool_use(&call, &result, &mock_ctx()).await;
}

// ── AuditHook ────────────────────────────────────────────

#[tokio::test]
async fn AuditHook_pre_tool_use返回Allow() {
    let hook = AuditHook;
    let call = mock_call("echo", json!({}));
    let decision = hook.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Allow));
}

#[test]
fn AuditHook_point为PreToolUse() {
    assert_eq!(AuditHook.point(), HookPoint::PreToolUse);
}

// ── DoomLoopHook ─────────────────────────────────────────

#[tokio::test]
async fn DoomLoopHook_首次调用放行() {
    let hook = DoomLoopHook::new(10, 3);
    let call = mock_call("echo", json!({"x": 1}));
    let decision = hook.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Allow));
}

#[tokio::test]
async fn DoomLoopHook_重复调用超阈值时拦截() {
    let hook = DoomLoopHook::new(10, 3);
    let call = mock_call("echo", json!({"x": 1}));
    let ctx = mock_ctx();

    // threshold=3：前 3 次放行，第 4 次拦截
    for i in 0..3 {
        let d = hook.pre_tool_use(&call, &ctx).await;
        assert!(matches!(d, HookDecision::Allow), "第 {} 次应放行", i + 1);
    }
    let d = hook.pre_tool_use(&call, &ctx).await;
    assert!(matches!(d, HookDecision::Deny { .. }), "第 4 次应拦截");
}

#[tokio::test]
async fn DoomLoopHook_不同参数不累计重复() {
    // window=10, threshold=3：交替调用各 3 次，每签名最多出现 3 次
    let hook = DoomLoopHook::new(10, 3);
    let ctx = mock_ctx();

    let call_a = mock_call("echo", json!({"x": 1}));
    let call_b = mock_call("echo", json!({"x": 2}));

    // 交替调用不同参数 3 轮，每签名在窗口中出现 count=2 < 3，不触发
    for _ in 0..3 {
        let da = hook.pre_tool_use(&call_a, &ctx).await;
        assert!(matches!(da, HookDecision::Allow));
        let db = hook.pre_tool_use(&call_b, &ctx).await;
        assert!(matches!(db, HookDecision::Allow));
    }

    // 对比：第 4 次相同调用 a，count=3 >= 3 触发拦截
    let da = hook.pre_tool_use(&call_a, &ctx).await;
    assert!(matches!(da, HookDecision::Deny { .. }), "相同签名达到阈值应拦截");
}

#[tokio::test]
async fn DoomLoopHook_不同session独立计数() {
    let hook = DoomLoopHook::new(10, 2);
    let call = mock_call("echo", json!({"x": 1}));

    let ctx_a = HookContext {
        session_id: "sa".into(),
        conversation_id: Some(1),
        batch: 0,
        turn: 1,
    };
    let ctx_b = HookContext {
        session_id: "sb".into(),
        conversation_id: Some(2),
        batch: 0,
        turn: 1,
    };

    // session A 调用 2 次（threshold=2，前 2 次放行）
    hook.pre_tool_use(&call, &ctx_a).await;
    hook.pre_tool_use(&call, &ctx_a).await;
    // session A 第 3 次应拦截
    let da = hook.pre_tool_use(&call, &ctx_a).await;
    assert!(matches!(da, HookDecision::Deny { .. }));

    // session B 独立计数，首次应放行
    let db = hook.pre_tool_use(&call, &ctx_b).await;
    assert!(matches!(db, HookDecision::Allow));
}

#[tokio::test]
async fn DoomLoopHook_滑动窗口淘汰旧记录后重新放行() {
    // window_size=3, threshold=2
    let hook = DoomLoopHook::new(3, 2);
    let ctx = mock_ctx();

    let call_a = mock_call("echo", json!({"x": 1}));
    let call_b = mock_call("echo", json!({"x": 2}));

    // call_a 调用 2 次（达到 threshold=2 但未超）
    hook.pre_tool_use(&call_a, &ctx).await; // window: [a]
    hook.pre_tool_use(&call_a, &ctx).await; // window: [a, a]

    // call_b 调用 2 次，将 a 的记录挤出窗口
    hook.pre_tool_use(&call_b, &ctx).await; // window: [a, a, b]
    hook.pre_tool_use(&call_b, &ctx).await; // window: [a, b, b]（a 被挤出）

    // 窗口中 a 仅剩 1 个 < 2，重新放行
    let da = hook.pre_tool_use(&call_a, &ctx).await;
    assert!(
        matches!(da, HookDecision::Allow),
        "窗口淘汰旧记录后应重新放行"
    );
}

#[test]
fn DoomLoopHook_default参数合理() {
    let hook = DoomLoopHook::default();
    assert_eq!(hook.name(), "doom_loop");
    assert_eq!(hook.point(), HookPoint::PreToolUse);
}

// ════════════════════════════════════════════════════════════════
// 演进重构步骤 7：ToolGate 决策优先级合并
// ════════════════════════════════════════════════════════════════

/// 总是挂起的 hook
struct SuspendHook;

#[async_trait::async_trait]
impl Hook for SuspendHook {
    fn name(&self) -> &str {
        "suspend"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
    async fn pre_tool_use(&self, _call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        HookDecision::Suspend {
            reason: "等待人工确认".into(),
        }
    }
}

/// 总是替换结果的 hook
struct SetResultHook;

#[async_trait::async_trait]
impl Hook for SetResultHook {
    fn name(&self) -> &str {
        "set_result"
    }
    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }
    async fn pre_tool_use(&self, _call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        HookDecision::SetResult {
            content: "前置结果".into(),
        }
    }
}

#[tokio::test]
async fn 优先级_Suspend高于Modify() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(ModifyHook { tag: "m1" }));
    engine.register(Arc::new(SuspendHook));
    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Suspend { ref reason } if reason == "等待人工确认"));
}

#[tokio::test]
async fn 优先级_SetResult高于Modify() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(ModifyHook { tag: "m1" }));
    engine.register(Arc::new(SetResultHook));
    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::SetResult { ref content } if content == "前置结果"));
}

#[tokio::test]
async fn 优先级_Deny高于Suspend() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(SuspendHook));
    engine.register(Arc::new(DenyHook { reason: "安全拒绝" }));
    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Deny { ref reason } if reason == "安全拒绝"));
}

#[tokio::test]
async fn 优先级_Suspend高于SetResult() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(SetResultHook));
    engine.register(Arc::new(SuspendHook));
    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Suspend { .. }));
}

#[tokio::test]
async fn 同优先级冲突_多个Suspend取首个() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(SuspendHook));
    engine.register(Arc::new(SuspendHook));
    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Suspend { .. }));
}

#[tokio::test]
async fn 同优先级冲突_多个SetResult取首个() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(SetResultHook));
    engine.register(Arc::new(SetResultHook));
    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::SetResult { .. }));
}

#[tokio::test]
async fn 收集合并_多个Modify以最后一个为准() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(ModifyHook { tag: "m1" }));
    engine.register(Arc::new(ModifyHook { tag: "m2" }));
    let call = mock_call("echo", json!({"x": 1}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    match decision {
        HookDecision::Modify { new_args } => {
            assert_eq!(new_args["modified_by"], "m2", "收集合并下取最后一个 Modify");
            assert_eq!(new_args["x"], 1, "基于原始参数，x 保留");
        }
        _ => panic!("应为 Modify"),
    }
}

// ════════════════════════════════════════════════════════════════
// 演进重构步骤 6：推理相位注入（BeforeInference / AfterInference）
// ════════════════════════════════════════════════════════════════

/// 推理前 hook——修改请求视图（追加消息 + 移除工具）
struct InjectBeforeHook;

#[async_trait::async_trait]
impl Hook for InjectBeforeHook {
    fn name(&self) -> &str {
        "inject_before"
    }
    fn point(&self) -> HookPoint {
        HookPoint::BeforeInference
    }
    async fn before_inference(&self, _ctx: &HookContext, req: &mut InferenceRequest) -> HookDecision {
        // 追加一条用户消息（模拟动态上下文注入）
        req.history.append(Message::user("注入的上下文"));
        // 清空工具清单（模拟工具收敛）
        req.tools.clear();
        HookDecision::Allow
    }
}

/// 推理后 hook——修改响应（强制转为 EndTurn 终止）
struct ForceEndTurnHook;

#[async_trait::async_trait]
impl Hook for ForceEndTurnHook {
    fn name(&self) -> &str {
        "force_end_turn"
    }
    fn point(&self) -> HookPoint {
        HookPoint::AfterInference
    }
    async fn after_inference(
        &self,
        _ctx: &HookContext,
        resp: &mut ProviderResponse,
    ) -> Result<(), String> {
        resp.stop_reason = StopReason::EndTurn;
        resp.tool_calls.clear();
        Ok(())
    }
}

/// 推理后 hook——返回错误
struct FailingAfterHook;

#[async_trait::async_trait]
impl Hook for FailingAfterHook {
    fn name(&self) -> &str {
        "failing_after"
    }
    fn point(&self) -> HookPoint {
        HookPoint::AfterInference
    }
    async fn after_inference(
        &self,
        _ctx: &HookContext,
        _resp: &mut ProviderResponse,
    ) -> Result<(), String> {
        Err("推理后处理异常".into())
    }
}

#[tokio::test]
async fn run_before_inference_调用hook并允许修改请求() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(InjectBeforeHook));

    let mut req = InferenceRequest {
        history: ConversationHistory::new("系统提示"),
        tools: vec![],
    };
    let decision = engine
        .run_before_inference(&mock_ctx(), &mut req)
        .await;
    assert!(matches!(decision, HookDecision::Allow));

    // hook 修改生效：追加了注入消息
    assert!(req.history.messages.iter().any(|m| matches!(
        m,
        Message {
            role: crate::shared::schema::chat::MessageRole::User,
            ..
        }
    )));
}

#[tokio::test]
async fn run_after_inference_调用hook并修改响应() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(ForceEndTurnHook));

    let mut resp = ProviderResponse {
        stop_reason: StopReason::ToolUse,
        text: None,
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "echo".into(),
            args: json!({}),
        }],
        cost_usd: 0.01,
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    };
    engine
        .run_after_inference(&mock_ctx(), &mut resp)
        .await
        .expect("推理后 hook 不应失败");

    // hook 修改生效：ToolUse → EndTurn，工具调用被清空
    assert_eq!(resp.stop_reason, StopReason::EndTurn);
    assert!(resp.tool_calls.is_empty());
}

#[tokio::test]
async fn run_after_inference_错误向上传播() {
    let mut engine = HookEngine::new();
    engine.register(Arc::new(FailingAfterHook));

    let mut resp = ProviderResponse {
        stop_reason: StopReason::EndTurn,
        text: Some("hi".into()),
        tool_calls: vec![],
        cost_usd: 0.0,
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    };
    let err = engine
        .run_after_inference(&mock_ctx(), &mut resp)
        .await
        .unwrap_err();
    assert!(
        err.contains("推理后处理异常"),
        "错误应携带 hook 上下文，实际：{err}"
    );
}

#[tokio::test]
async fn 相位hook不参与pre_tool_use决策() {
    // BeforeInference / AfterInference hook 不应影响 PreToolUse 的合并结果
    let mut engine = HookEngine::new();
    engine.register(Arc::new(InjectBeforeHook));
    engine.register(Arc::new(ForceEndTurnHook));

    let call = mock_call("echo", json!({}));
    let decision = engine.pre_tool_use(&call, &mock_ctx()).await;
    assert!(matches!(decision, HookDecision::Allow));
}
