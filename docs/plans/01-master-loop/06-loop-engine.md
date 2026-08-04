# 步骤 6：LoopEngine 状态机核心循环

> 文件：`src/agent/loop_engine.rs`
> 依赖：步骤 1~5 全部（Tool、Registry、Hook、Session、Provider）+ 步骤 4（ConversationContext）
>
> **大改造变更**：LoopEngine 持有 `Option<ConversationContext>`，运行中实时持久化消息和工具执行审计。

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
use crate::shared::db::agent_store::ConversationContext;
use crate::shared::schema::chat::{ToolCall, ToolResult, Message};

/// Master Loop 引擎——工具使用状态机的核心实现
pub struct LoopEngine {
    /// LLM Provider（推理）
    provider: Box<dyn LlmProvider>,
    /// 工具注册表（执行）
    registry: ToolRegistry,
    /// Hook 引擎（拦截/审计）
    hooks: HookEngine,
    /// 持久化上下文（可选）
    ///
    /// 有值时运行中实时持久化消息和工具执行审计；
    /// 无值时纯内存运行（测试场景）。
    store: Option<ConversationContext>,
}

impl LoopEngine {
    pub fn new(
        provider: Box<dyn LlmProvider>,
        registry: ToolRegistry,
        hooks: HookEngine,
        store: Option<ConversationContext>,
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

这是 LoopEngine 的 `run()` 方法，精确对应方案决策中的状态机（含持久化时机）：

```rust
async fn run(&self, session: &mut Session, user_input: &str) -> Result<LoopOutcome> {
    // ── INIT ──
    session.append(Message::user(user_input));
    // 用户输入也落盘
    if let Some(ref store) = self.store {
        store.save_msg(session.history.messages.last().unwrap(), None).await?;
    }

    loop {
        let turn = session.budget.turns;

        // ── REASON ── LLM 推理
        let response = self.provider
            .chat(&session.history, &self.registry.tool_specs())
            .await?;

        // 记录 assistant 消息（文本或工具调用）
        let assistant_msg = response.to_message();
        session.append(assistant_msg.clone());

        // ── 持久化：assistant 消息落盘 ──
        if let Some(ref store) = self.store {
            store.save_msg(&assistant_msg, Some(turn as i32)).await?;
        }

        // 消费预算
        session.consume_turn(response.cost_usd);

        // ── CAP：预算/状态同步 ──
        if let Some(ref store) = self.store {
            store.update_status("running", session.budget.turns as i32, session.budget.cost_usd).await?;
        }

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
        let tool_results = self.dispatch_tools(&response.tool_calls, &ctx, turn).await?;

        // ── FEEDBACK ── 工具结果注入上下文
        for result in &tool_results {
            let msg = Message::tool_result(result);
            session.append(msg.clone());

            // ── 持久化：tool_result 消息落盘 ──
            if let Some(ref store) = self.store {
                store.save_msg(&msg, Some(turn as i32)).await?;
            }
        }
    }
}
```

---

## 6.3 工具调度（DISPATCH）

方案决策的核心：只读并行 / 有状态串行。

```rust
/// 工具调度——按 read_only 分组，只读并行 + 有状态串行
///
/// turn 参数用于工具执行审计记录
async fn dispatch_tools(
    &self,
    calls: &[ToolCall],
    ctx: &ToolContext,
    turn: usize,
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
        let store = self.store.as_ref(); // 注意：实际实现需 Arc 或克隆
        async move {
            self.execute_single_tool(call, &ctx, turn, store).await
        }
    }).collect();

    let ro_results = futures::future::join_all(ro_futures).await;
    results.extend(ro_results);

    // ── 有状态工具：串行执行 ──
    for call in &stateful {
        let result = self.execute_single_tool(call, ctx, turn, self.store.as_ref()).await;
        results.push(result);
    }

    // 按原始顺序排序结果（保证 tool_use_id 对应正确）
    results.sort_by_key(|r| {
        calls.iter().position(|c| c.id == r.tool_use_id).unwrap_or(usize::MAX)
    });

    Ok(results)
}
```

### 单个工具执行（含 Hook 拦截 + 审计写入）

```rust
/// 执行单个工具，含 PreToolUse / PostToolUse hook + 工具执行审计
async fn execute_single_tool(
    &self,
    call: &ToolCall,
    ctx: &ToolContext,
    turn: usize,
    store: Option<&ConversationContext>,
) -> ToolResult {

    let hook_ctx = HookContext {
        session_id: ctx.session_id.clone(),
        turn: ctx.turn,
    };

    let start = std::time::Instant::now();

    // ── HOOK_PRE ──
    let (result, denied_by_hook) = match self.hooks.pre_tool_use(call, &hook_ctx).await {
        HookDecision::Allow => {
            // 正常执行
            let result = match self.registry.get(&call.name) {
                Some(tool) => tool.call(call.args.clone(), ctx).await,
                None => ToolResult::error(&call.id, format!("未知工具：{}", call.name)),
            };
            (result, None)
        }
        HookDecision::Deny { reason } => {
            // 拦截——不执行工具
            let result = ToolResult::error(&call.id, format!("工具被拦截：{reason}"));
            (result, Some("pre_tool_use_hook"))  // 实际记录具体 hook name
        }
        HookDecision::Modify { new_args } => {
            // 用修改后的参数继续
            let mut modified_call = call.clone();
            modified_call.args = new_args;
            let result = match self.registry.get(&modified_call.name) {
                Some(tool) => tool.call(modified_call.args.clone(), ctx).await,
                None => ToolResult::error(&modified_call.id, format!("未知工具：{}", modified_call.name)),
            };
            (result, None)
        }
    };

    let duration_ms = start.elapsed().as_millis() as i64;

    // ── HOOK_POST ──
    self.hooks.post_tool_use(call, &result, &hook_ctx).await;

    // ── 工具执行审计写入 ──
    if let Some(store) = store {
        let result_summary = truncate(&result.content, 4096);
        // 审计写入失败不阻塞 loop，仅 warn 日志
        if let Err(e) = store.save_tool_execution(
            turn as i32,
            &call.name,
            Some(&call.id),
            &call.args,
            &result_summary,
            result.is_error,
            denied_by_hook,
            duration_ms,
        ).await {
            tracing::warn!(error = %e, tool = %call.name, "工具执行审计写入失败");
        }
    }

    result
}

/// 截断字符串到指定字节长度
fn truncate(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        s.to_string()
    } else {
        let mut end = max_bytes;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...（已截断，共 {} 字节）", &s[..end], s.len())
    }
}
```

---

## 6.4 状态流转图（对应方案决策，含持久化）

```
INIT
  │ session.append(user_input)
  │ store.save_msg(user_msg)              ← 持久化
  ▼
REASON ◀─────────────────────────────────┐
  │ provider.chat(history, tools)        │
  │ store.save_msg(assistant_msg, turn)   │ 持久化
  ▼                                      │
CAP: store.update_status(running, ...)    │ 持久化
  │                                      │
判断 stop_reason                         │
  ├─ EndTurn ──▶ Completed               │
  ├─ Budget ───▶ BudgetExhausted         │
  │                                      │
  └─ ToolUse                             │
       │                                 │
       ▼                                 │
PLAN + DISPATCH                          │
  ├─ read_only → 并行 batch              │
  └─ stateful → 串行                     │
       │                                 │
       ▼                                 │
HOOK_PRE → 执行 → HOOK_POST              │
  │ store.save_tool_execution(...)       │ 持久化（审计）
  ▼                                      │
FEEDBACK ────────────────────────────────┘
  session.append(tool_results)
  store.save_msg(tool_result_msg, turn)   ← 持久化
```

---

## 6.5 持久化与审计的设计原则

1. **持久化是可选的**：`store: Option<ConversationContext>`。有值时实时持久化，无值时全部跳过。LoopEngine 的同一套代码既能跑产品级场景，又能跑轻量测试。

2. **审计写入不阻塞 loop**：`save_tool_execution` 失败时仅 `warn!` 日志，不中断循环。审计是可观测性手段，不应因审计故障影响 agent 正常运行。

3. **消息落盘失败则中断**：`save_msg` 失败用 `?` 向上传播——消息丢失比审计丢失严重得多，属于不可恢复错误。

4. **工具执行审计的完整覆盖**：Allow / Deny / Modify 三种 Hook 决策都写审计记录。Deny 记录 `denied_by_hook`，让运维能区分"工具本身失败"和"被策略拦截"。

5. **结果摘要截断**：`result_summary` 截断至 4KB，避免把 100MB 的脚本输出存到 DB。

---

## 6.6 设计要点

1. **LoopEngine 不持有 Session**：`run()` 接收 `&mut Session`，调用方负责创建和持有 Session。这让 LoopEngine 可复用于不同 session（多 agent 编排时每个子 agent 各有 Session）。

2. **工具结果排序**：并行执行后按原始 `tool_use_id` 顺序排序，保证回传给 LLM 的结果顺序与调用顺序一致。

3. **未知工具返回 isError 而非 panic**：`ToolResult::error("未知工具：xxx")`——agent 观察错误后自行修正。这符合方案决策的"isError 不中断"铁律。

4. **Hook 拦截是工具执行的前置步骤**：`execute_single_tool` 内先过 hook，再执行。Deny 的 reason 作为 tool_result 回传，agent 能看到"为什么被拦截"。

5. **不混入编排逻辑**：LoopEngine 是单 agent 闭环。多 agent 编排在更上层（Orchestrator 持有多个 LoopEngine 实例），内核零改动。

6. **错误传播分层**：
   - Provider 调用失败（网络错误等）用 `?` 向上传播——不可恢复的基础设施错误
   - 消息落盘失败用 `?` 向上传播——数据完整性错误
   - 审计写入失败仅 `warn!`——可观测性降级但不影响主流程
   - 工具执行失败返回 `isError`——agent 自我修正

---

## 6.7 调用关系总图

```
agent run 命令入口（步骤 9）
  │
  ├── db = DatabaseConnection::from_config(&cfg)
  ├── INSERT chat_conversations → conversation_id
  ├── ctx = ConversationContext::new(db, conversation_id)
  │
  ├── Session::new(config, conversation_id, tenant_id, user_id)
  ├── provider::build_provider(&cfg)     → Box<dyn LlmProvider>
  ├── ToolRegistry::new() + register(...)  → ToolRegistry
  ├── HookEngine::new() + register(...)    → HookEngine
  │
  ├── LoopEngine::new(provider, registry, hooks, Some(ctx))
  │
  └── engine.run(&mut session, user_input)
        │
        ├── provider.chat(&history, &specs)        ← REASON
        ├── ctx.save_msg(&assistant_msg, turn)     ← 持久化
        ├── ctx.update_status("running", ...)      ← CAP 同步
        │
        ├── hooks.pre_tool_use(&call)              ← HOOK_PRE
        ├── registry.get(name).call(args, ctx)     ← DISPATCH
        ├── hooks.post_tool_use(&call, &result)    ← HOOK_POST
        ├── ctx.save_tool_execution(...)           ← 审计
        │
        ├── session.append(result_msg)             ← FEEDBACK
        ├── ctx.save_msg(&result_msg, turn)        ← 持久化
        │
        └── session.is_budget_exhausted()          ← CAP

LoopEngine 结束后（在上层）：
  │
  └── ctx.update_status("completed", turns, cost)  ← 最终状态
```
