# 步骤 7：ToolGate 三级拦截（Hook 决策优先级合并）

> 文件：`src/agent/hook/trait.rs` + `src/agent/hook/mod.rs` + `src/agent/loop_engine.rs`
> 依赖：[步骤 5](./05-resume-flow.md)（Suspend 联动）、[步骤 6](./06-phase-injection.md)（HookEngine 派发结构）
> 对应契约：`agent-contract.md` §4（决策合并规则）、`coding-rule.md` §10.3

---

## 目标

- `HookDecision` 增加 `Suspend` / `SetResult` 变体。
- `HookEngine::pre_tool_use` 从"逐 hook 即决"改为"**收集全部决策 → 按优先级合并**"：`Deny(Block) > Suspend > SetResult > Modify > Allow`。
- 同优先级冲突取首个 + `warn!`；`Suspend` 决策联动步骤 4/5 的挂起流程。

## 模块结构

```
src/agent/
├── hook/trait.rs     ← [改] HookDecision +Suspend / +SetResult
├── hook/mod.rs       ← [改] pre_tool_use 收集合并（优先级裁决）
└── loop_engine.rs    ← [改] execute_single_tool 改为"裁决 → 执行"两段
```

## 核心定义

```rust
// ── hook/trait.rs ──
pub enum HookDecision {
    Allow,
    /// 拦截（Block）——最高优先级，安全拒绝
    Deny { reason: String },
    /// 修改参数后放行
    Modify { new_args: serde_json::Value },
    /// 挂起——等待外部决策（联动步骤 4/5 的 suspended_calls 流程）
    Suspend { reason: String },
    /// 跳过执行，直接使用给定结果（前端工具 / 决策回填）
    SetResult { content: String },
}

// ── hook/mod.rs ──
impl HookEngine {
    /// 收集全部 PreToolUse 决策并按优先级合并
    ///   Deny(Block) > Suspend > SetResult > Modify > Allow
    ///   同优先级冲突 → 取首个 + warn!（视为配置错误）
    pub async fn pre_tool_use(&self, call: &ToolCall, ctx: &HookContext) -> HookDecision;
}

// ── loop_engine.rs ──
async fn execute_single_tool(...) -> ToolResult {
    // 阶段 1 裁决：收集合并 PreToolUse 决策
    //   Deny      → ToolResult::error(denied_by_hook="pre_tool_use")
    //   Suspend   → 记录 suspended_calls + run_status=Waiting（复用步骤 4 流程），本轮终止
    //   SetResult → ToolResult::ok(content)，不执行工具
    //   Modify    → 用 new_args 执行
    //   Allow     → 原参数执行
    // 阶段 2 执行 + PostToolUse 审计（保持"执行后通知"语义，不参与拦截）
}
```

## 调用关系

```
PreToolUse hooks（AuditHook / DoomLoopHook / 未来权限插件…）
        │  各自返回 HookDecision
        ▼
HookEngine::pre_tool_use 收集全部 → 优先级合并
        │
        ├─ Deny   → 拦截，返回 error
        ├─ Suspend→ 挂起流程（步骤 4：suspended_calls → Suspended）
        ├─ SetResult → 直接用结果，不执行
        ├─ Modify → 新参数执行
        └─ Allow  → 原参数执行
```

## 设计要点

1. **拦截与执行分离**（对齐 ADR-0016）：决策（ToolGate）与执行副作用（PostToolUse 审计）职责分开；`BeforeToolExecute` 类似物暂不引入，避免过度设计。
2. **Deny 优先级提升是行为变化**：改造前"先到先得"，改造后 Deny 一律压过 Suspend/SetResult——现有 AuditHook/DoomLoopHook 均返回 Allow，行为不变，但需在 release notes 注明语义变化。
3. **`HookDecision` 新增变体是显式变更**：老代码 match 需补分支（编译期强制），符合"显式优于隐式"（`coding-rule.md` 命名/清晰性原则）。
4. **与步骤 5 联动**：`Suspend` 决策与 `ask_user` 工具的挂起走**同一条** `suspended_calls` 持久化流程（`agent-contract.md` §3 挂起信号），恢复语义一致。
