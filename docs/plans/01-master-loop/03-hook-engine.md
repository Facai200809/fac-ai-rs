# 步骤 3：Hook 引擎（PreToolUse / PostToolUse）

> 文件：`src/agent/hook/`（多文件模块）
> 依赖：[步骤 1](./01-core-types.md)（ToolCall、ToolResult，来自 shared/schema/chat）

---

## 目标

在 LoopEngine 的工具调用前后提供可插拔的拦截点。根据方案决策，云端沙箱场景下不需要权限审批，但 Hook 仍用于：
- **审计日志**：记录每次工具调用和结果
- **限流**：控制高频工具的调用速率
- **工具注入**：动态修改工具参数或结果
- **doom_loop 检测**：检测 agent 卡死，注入 recovery 提示

---

## 模块结构

```
src/agent/hook/
├── mod.rs         ← HookEngine 调度器 + 模块出口
├── trait.rs       ← Hook trait + HookPoint + HookDecision + HookContext
├── audit.rs       ← AuditHook（审计日志）
└── doom_loop.rs   ← DoomLoopHook（死循环检测）
```

### 现状 → 目标迁移

> ✅ **本步骤已实现**（全部内容在单文件 `src/agent/hook.rs`），实现时按以下拆分映射迁移：
>
> | 内容 | 现状位置 | 目标位置 |
> |------|---------|---------|
> | `HookEngine`（调度器） | `hook.rs` 第 75-148 行 | `hook/mod.rs` |
> | `Hook` trait + `HookPoint` + `HookDecision` + `HookContext` | `hook.rs` 第 14-73 行 | `hook/trait.rs` |
> | `AuditHook` | `hook.rs` 第 152-176 行 | `hook/audit.rs` |
> | `DoomLoopHook` | `hook.rs` 第 178-245 行 | `hook/doom_loop.rs` |
>
> 拆分后 `hook/mod.rs` 负责：
> - 声明 `#[path = "trait.rs"] pub mod hook_trait;` + `pub mod audit; pub mod doom_loop;`
> - `pub use hook_trait::{Hook, HookPoint, HookDecision, HookContext};`
> - `pub use audit::AuditHook; pub use doom_loop::DoomLoopHook;`
> - 保证外部访问路径不变：`crate::agent::hook::HookEngine` / `crate::agent::hook::Hook` 等

---

## 3.1 Hook trait

```rust
use crate::shared::schema::chat::{ToolCall, ToolResult};

/// Hook 拦截点
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPoint {
    /// 工具执行前——可拦截、修改参数、放行
    PreToolUse,
    /// 工具执行后——审计、后处理
    PostToolUse,
}

/// Hook 接口——所有 hook 实现此 trait
#[async_trait::async_trait]
pub trait Hook: Send + Sync {
    /// Hook 名称（用于日志标识）
    fn name(&self) -> &str;

    /// 在哪个拦截点生效
    fn point(&self) -> HookPoint;

    /// PreToolUse 的拦截决策
    async fn pre_tool_use(&self, call: &ToolCall, ctx: &HookContext) -> HookDecision { ... }

    /// PostToolUse 的回调
    async fn post_tool_use(&self, call: &ToolCall, result: &ToolResult, ctx: &HookContext) { ... }
}
```

### HookDecision（PreToolUse 决策）

```rust
/// PreToolUse 的拦截决策
#[derive(Debug, Clone)]
pub enum HookDecision {
    /// 放行——正常执行工具
    Allow,
    /// 拦截——不执行工具，直接返回 feedback 消息给 LLM
    Deny {
        /// 反馈给 LLM 的原因（注入 tool_result）
        reason: String,
    },
    /// 修改参数后放行
    Modify {
        new_args: serde_json::Value,
    },
}
```

### HookContext（Hook 运行上下文）

```rust
/// Hook 执行时的上下文
#[derive(Debug, Clone)]
pub struct HookContext {
    pub session_id: String,
    /// 关联的 Conversation ID（None 表示纯内存模式）
    pub conversation_id: Option<i64>,
    pub turn: usize,
}
```

---

## 3.2 HookEngine（Hook 调度器）

```rust
use std::sync::Arc;

/// Hook 引擎——管理所有注册的 hook，按拦截点统一调度
#[derive(Default)]
pub struct HookEngine {
    hooks: Vec<Arc<dyn Hook>>,
}

impl HookEngine {
    pub fn new() -> Self { ... }

    /// 注册 hook
    pub fn register(&mut self, hook: Arc<dyn Hook>) { ... }

    /// 执行所有 PreToolUse hook，合并决策
    ///
    /// 多个 hook 的决策合并规则：
    /// - 全部 Allow → 放行
    /// - 任一 Deny  → 拦截（取第一个 Deny 的 reason）
    /// - 任一 Modify → 以最后一个 Modify 为准
    /// - 优先级：Deny > Modify > Allow
    pub async fn pre_tool_use(
        &self,
        call: &ToolCall,
        ctx: &HookContext,
    ) -> HookDecision { ... }

    /// 执行所有 PostToolUse hook（用于审计/日志）
    pub async fn post_tool_use(
        &self,
        call: &ToolCall,
        result: &ToolResult,
        ctx: &HookContext,
    ) { ... }
}
```

---

## 3.3 内置 Hook（audit.rs / doom_loop.rs）

### AuditHook（审计日志，audit.rs）

```rust
/// 审计 hook——记录每次工具调用
pub struct AuditHook;

#[async_trait]
impl Hook for AuditHook {
    fn name(&self) -> &str { "audit" }
    fn point(&self) -> HookPoint { HookPoint::PreToolUse }

    async fn pre_tool_use(&self, call: &ToolCall, ctx: &HookContext) -> HookDecision {
        tracing::info!(
            session = %ctx.session_id,
            turn = ctx.turn,
            tool = %call.name,
            "工具调用"
        );
        HookDecision::Allow
    }
}
```

### DoomLoopHook（死循环检测，doom_loop.rs）

```rust
/// 死循环检测 hook——检测 agent 重复调用相同工具+参数
///
/// 借鉴 OpenCode 的 doom_loop 思路：在滑动窗口内检测
/// 相同 (tool_name, args) 元组的重复次数，超阈值时拦截。
pub struct DoomLoopHook {
    /// 滑动窗口大小（最近 N 次调用）
    window_size: usize,
    /// 重复阈值（窗口内相同调用超过此次数则判定为死循环）
    threshold: usize,
    /// 调用历史（session_id → 最近 N 次调用签名）
    history: tokio::sync::Mutex<HashMap<String, VecDeque<String>>>,
}
```

工作流程：

```
每次 PreToolUse：
  1. 计算调用签名 = format!("{tool_name}:{args_json}")
  2. 取 session 最近的 window_size 次签名
  3. 统计相同签名出现次数
  4. 若 >= threshold → 返回 Deny {
       reason: "检测到重复调用，你可能陷入了循环。请换一种方法。"
     }
  5. 否则 → Allow，并将签名追加到历史窗口
```

---

## 3.4 调用关系

```
LoopEngine（步骤 6）
    │
    │  工具调度前：
    │  ├── hook_engine.pre_tool_use(&call, &ctx) → HookDecision
    │  │     ├── Allow   → 正常执行 tool.call()
    │  │     ├── Deny    → 跳过执行，注入 "工具被拦截：reason" 到上下文
    │  │     └── Modify  → 用 new_args 执行 tool.call()
    │  │
    │  工具执行后：
    │  └── hook_engine.post_tool_use(&call, &result, &ctx)
    │        └── （审计日志、结果记录等）
    │
    ▼
  下一轮 REASON
```

---

## 3.5 设计要点

1. **Hook 可选**：`HookEngine` 可以为空（默认），LoopEngine 照常工作。Hook 是锦上添花，不是必需。

2. **PreToolUse 优先级 Deny > Modify > Allow**：安全优先，任一 hook 拒绝则不执行。

3. **DoomLoopHook 用 Mutex 保护状态**：因为它有可变状态（调用历史），需线程安全。`Arc<dyn Hook>` + 内部 `Mutex` 模式。

4. **Hook 不直接修改 LoopEngine 状态**：Hook 通过返回 `HookDecision` 间接影响 loop 行为，LoopEngine 仍是唯一的状态管理者。

5. **PostToolUse 无返回值**：它是通知型 hook，不能改变已发生的执行结果，只用于审计/监控。
