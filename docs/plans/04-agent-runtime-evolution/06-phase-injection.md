# 步骤 6：推理相位注入（BeforeInference / AfterInference）

> 文件：`src/agent/hook/trait.rs` + `src/agent/hook/mod.rs` + `src/agent/loop_engine.rs`
> 依赖：无（独立，可并行）
> 对应契约：`agent-contract.md` §4（拦截点表）、`coding-rule.md` §10.4

---

## 目标

- `HookPoint` 增加 `BeforeInference` / `AfterInference`。
- `Hook` trait 增加两个带默认实现的方法（**向后兼容**，现有 hook 零改动）。
- `InferenceRequest` 作为推理请求的可变视图；LoopEngine 在 `provider.chat_stream` 前后调用注入点。

## 模块结构

```
src/agent/
├── hook/trait.rs     ← [改] HookPoint +2；Hook +2 默认方法；+InferenceRequest
├── hook/mod.rs       ← [改] HookEngine +run_before_inference / +run_after_inference
└── loop_engine.rs    ← [改] REASON 段接线
```

## 核心定义

```rust
// ── hook/trait.rs ──
pub enum HookPoint {
    PreToolUse,
    PostToolUse,
    BeforeInference,   // 新
    AfterInference,    // 新
}

/// 推理请求的可变视图（BeforeInference hooks 修改它）
pub struct InferenceRequest {
    pub history: ConversationHistory,   // 可增删消息
    pub tools: Vec<ToolSpec>,           // 可增删工具
}

#[async_trait::async_trait]
pub trait Hook: Send + Sync {
    // ...现有方法...
    /// 推理前：默认放行；返回 Modify 可修改请求内容
    async fn before_inference(&self, _ctx: &HookContext, _req: &mut InferenceRequest) -> HookDecision {
        HookDecision::Allow
    }
    /// 推理后：默认空操作；可修改响应 / 请求终止
    async fn after_inference(&self, _ctx: &HookContext, _resp: &mut ProviderResponse) -> Result<(), String> {
        Ok(())
    }
}

// ── hook/mod.rs ──
impl HookEngine {
    pub async fn run_before_inference(&self, ctx: &HookContext, req: &mut InferenceRequest) -> HookDecision;
    pub async fn run_after_inference(&self, ctx: &HookContext, resp: &mut ProviderResponse) -> Result<(), String>;
}

// ── loop_engine.rs ──
async fn run_inner(&self, session: &mut Session) -> anyhow::Result<LoopOutcome> {
    // ── REASON（原 provider.chat_stream 调用处）──
    let mut req = InferenceRequest {
        history: session.history.clone(),          // 简化：克隆副本，避免 &mut 借用冲突
        tools: self.registry.tool_specs(),
    };
    let _ = self.hooks.run_before_inference(&hook_ctx, &mut req).await;
    let mut response = self.provider
        .chat_stream(&req.history, &req.tools, self.event_sink.as_ref())
        .await?;
    self.hooks.run_after_inference(&hook_ctx, &mut response).await?;
    // 后续终止判断照常（hook 可把 response 改为 EndTurn / 清空 tool_calls 触发终止）
}
```

## 调用关系

```
LoopEngine REASON
  ├─▶ hooks.run_before_inference(ctx, &mut req)  ──▶ 修改 history/tools（可选）
  ├─▶ provider.chat_stream(&req.history, &req.tools, sink)
  └─▶ hooks.run_after_inference(ctx, &mut resp)   ──▶ 修改响应 / 请求终止
```

## 设计要点

1. **向后兼容**：`Hook` 新方法带默认实现，现有 `AuditHook` / `DoomLoopHook` 零改动（`agent-contract.md` §4 保证 HookEngine 可空）。
2. **克隆副本先行**：`InferenceRequest.history` 持有克隆而非 `&mut Session`，避免借用冲突；一期接受内存开销，后续可改 `Arc` 写时复制。
3. **注入点是 03 计划（ContextBuilder）的前置**：后续动态 system prompt（工具清单 + 冷/温记忆注入）改为在 `BeforeInference` 组装，替换"run 开头一次性 `set_system_prompt`"。
4. **Hook 不直接改 Session**（`coding-rule.md` §10.4）：只能通过 `InferenceRequest` / `ProviderResponse` 间接影响，与 `coding-rule.md` §4"Hook 只能通过返回决策间接影响"一致。
