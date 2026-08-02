# 步骤 6：LoopEngine 状态机核心循环

> 文件：`src/agent/loop_engine.rs`
> 依赖：步骤 1~5 全部（Tool、Registry、Hook、Session、Provider）

---

## 目标

实现方案决策中的状态机核心循环。这是 master loop 的心脏——一个确定、可控、可观测的 tool-use 循环。

---

## 模块结构

```
src/agent/
└── loop_engine.rs    ← LoopEngine（状态机核心，单文件足够）
```

---

## 6.1 LoopEngine 结构

```rust
use crate::agent::provider::LlmProvider;
use crate::agent::tool::ToolRegistry;
use crate::agent::hook::HookEngine;
use crate::agent::session::Session;
use crate::shared::schema::chat::{ToolCall, ToolResult};

/// Master Loop 引擎——工具使用状态机的核心实现
pub struct LoopEngine {
    /// LLM Provider（推理）
    provider: Box<dyn LlmProvider>,
    /// 工具注册表（执行）
    registry: ToolRegistry,
    /// Hook 引擎（拦截/审计）
    hooks: HookEngine,
}

impl LoopEngine {
    pub fn new(
        provider: Box<dyn LlmProvider>,
        registry: ToolRegistry,
        hooks: HookEngine,
    ) -> Self { ... }

    /// 运行完整循环
    ///
    /// 从用户输入开始，reason → tool → feedback 循环，
    /// 直到 EndTurn 或预算耗尽。
    pub async fn run(&self, session: &mut Session, user_input: &str) -> anyhow::Result<LoopOutcome> { ... }
}
```

### LoopOutcome（循环结果）

```rust
/// 一次完整 loop 的结果
#[derive(Debug)]
pub enum LoopOutcome {
    /// 正常完成（模型 EndTurn）
    Completed { text: String },
    /// 预算耗尽
    BudgetExhausted {
        turns: usize,
        cost_usd: f64,
        partial: Option<String>,
    },
}
```

---

## 6.2 核心循环伪代码

这是 LoopEngine 的 `run()` 方法，精确对应方案决策中的状态机：

```rust
async fn run(&self, session: &mut Session, user_input: &str) -> Result<LoopOutcome> {
    // ── INIT ──
    session.append(Message::user(user_input));

    loop {
        // ── REASON ── LLM 推理
        let response = self.provider
            .chat(&session.history, &self.registry.tool_specs())
            .await?;

        // 记录 assistant 消息（文本或工具调用）
        session.append(response.to_message());

        // 消费预算
        session.consume_turn(response.cost_usd);

        // ── 终止判断 ──
        if response.stop_reason == StopReason::EndTurn {
            return Ok(LoopOutcome::Completed {
                text: response.text.unwrap_or_default(),
            });
        }

        if session.is_budget_exhausted() {
            return Ok(LoopOutcome::BudgetExhausted {
                turns: session.budget.turns,
                cost_usd: session.budget.cost_usd,
                partial: response.text,
            });
        }

        // stop_reason != ToolUse 也不是 EndTurn（如 MaxTokens）
        if response.stop_reason != StopReason::ToolUse {
            return Ok(LoopOutcome::Completed {
                text: response.text.unwrap_or_default(),
            });
        }

        // ── PLAN + DISPATCH + FEEDBACK ──
        let ctx = session.tool_context();
        let tool_results = self.dispatch_tools(&response.tool_calls, &ctx).await?;

        // ── FEEDBACK ── 工具结果注入上下文
        for result in tool_results {
            session.append(Message::tool_result(&result));
        }
    }
}
```

---

## 6.3 工具调度（DISPATCH）

方案决策的核心：只读并行 / 有状态串行。

```rust
/// 工具调度——按 read_only 分组，只读并行 + 有状态串行
async fn dispatch_tools(
    &self,
    calls: &[ToolCall],
    ctx: &ToolContext,
) -> anyhow::Result<Vec<ToolResult>> {

    let mut results = Vec::with_capacity(calls.len());

    // 按 read_only 分两组
    let (read_only, stateful): (Vec<_>, Vec<_>) = calls
        .iter()
        .partition(|call| {
            self.registry.get(&call.name)
                .map(|t| t.read_only())
                .unwrap_or(false)
        });

    // ── 只读工具：并行 batch 执行 ──
    let ro_futures: Vec<_> = read_only.iter().map(|call| {
        let ctx = ctx.clone();
        async move {
            self.execute_single_tool(call, &ctx).await
        }
    }).collect();

    let ro_results = futures::future::join_all(ro_futures).await;
    results.extend(ro_results);

    // ── 有状态工具：串行执行 ──
    for call in &stateful {
        let result = self.execute_single_tool(call, ctx).await;
        results.push(result);
    }

    // 按原始顺序排序结果（保证 tool_use_id 对应正确）
    results.sort_by_key(|r| {
        calls.iter().position(|c| c.id == r.tool_use_id).unwrap_or(usize::MAX)
    });

    Ok(results)
}
```

### 单个工具执行（含 Hook 拦截）

```rust
/// 执行单个工具，含 PreToolUse / PostToolUse hook
async fn execute_single_tool(
    &self,
    call: &ToolCall,
    ctx: &ToolContext,
) -> ToolResult {

    let hook_ctx = HookContext {
        session_id: ctx.session_id.clone(),
        turn: ctx.turn,
    };

    // ── HOOK_PRE ──
    match self.hooks.pre_tool_use(call, &hook_ctx).await {
        HookDecision::Allow => { /* 正常执行 */ }
        HookDecision::Deny { reason } => {
            return ToolResult::error(&call.id, format!("工具被拦截：{reason}"));
        }
        HookDecision::Modify { new_args } => {
            // 用修改后的参数继续
            let mut call = call.clone();
            call.args = new_args;
        }
    }

    // ── 执行工具（找不到则返回 isError）──
    let result = match self.registry.get(&call.name) {
        Some(tool) => tool.call(call.args.clone(), ctx).await,
        None => ToolResult::error(&call.id, format!("未知工具：{}", call.name)),
    };

    // ── HOOK_POST ──
    self.hooks.post_tool_use(call, &result, &hook_ctx).await;

    result
}
```

---

## 6.4 状态流转图（对应方案决策）

```
INIT
  │ session.append(user_input)
  ▼
REASON ◀─────────────────────────┐
  │ provider.chat(history, tools)│
  ▼                              │
判断 stop_reason                 │
  ├─ EndTurn ──▶ Completed       │
  ├─ Budget ───▶ BudgetExhausted │
  │                              │
  └─ ToolUse                     │
       │                         │
       ▼                         │
PLAN + DISPATCH                  │
  ├─ read_only → 并行 batch      │
  └─ stateful → 串行             │
       │                         │
       ▼                         │
HOOK_PRE → 执行 → HOOK_POST      │
       │                         │
       ▼                         │
FEEDBACK ────────────────────────┘
  session.append(tool_results)
```

---

## 6.5 设计要点

1. **LoopEngine 不持有 Session**：`run()` 接收 `&mut Session`，调用方负责创建和持有 Session。这让 LoopEngine 可复用于不同 session（多 agent 编排时每个子 agent 各有 Session）。

2. **工具结果排序**：并行执行后按原始 `tool_use_id` 顺序排序，保证回传给 LLM 的结果顺序与调用顺序一致。

3. **未知工具返回 isError 而非 panic**：`ToolResult::error("未知工具：xxx")`——agent 观察错误后自行修正。这符合方案决策的"isError 不中断"铁律。

4. **Hook 拦截是工具执行的前置步骤**：`execute_single_tool` 内先过 hook，再执行。Deny 的 reason 作为 tool_result 回传，agent 能看到"为什么被拦截"。

5. **不混入编排逻辑**：LoopEngine 是单 agent 闭环。多 agent 编排在更上层（Orchestrator 持有多个 LoopEngine 实例），内核零改动。

6. **错误传播**：Provider 调用失败（网络错误等）用 `?` 向上传播——这是不可恢复的基础设施错误，与工具执行错误（isError）不同。

---

## 6.6 调用关系总图

```
agent run 命令入口（步骤 9）
  │
  ├── Session::new(config)
  ├── provider::build_provider(&cfg)     → Box<dyn LlmProvider>
  ├── ToolRegistry::new() + register(...)  → ToolRegistry
  ├── HookEngine::new() + register(...)    → HookEngine
  │
  ├── LoopEngine::new(provider, registry, hooks)
  │
  └── engine.run(&mut session, user_input)
        │
        ├── provider.chat(&history, &specs)   ← REASON
        │
        ├── hooks.pre_tool_use(&call)          ← HOOK_PRE
        │
        ├── registry.get(name).call(args, ctx) ← DISPATCH
        │
        ├── hooks.post_tool_use(&call, &result)← HOOK_POST
        │
        ├── session.append(result_msg)         ← FEEDBACK
        │
        └── session.is_budget_exhausted()      ← CAP
```
