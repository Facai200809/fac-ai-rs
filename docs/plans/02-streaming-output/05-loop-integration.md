# 步骤 5：LoopEngine 改造 + agent 入口

> 文件：`src/agent/loop_engine.rs`（修改）、`src/agent/mod.rs`（修改）
> 依赖：[步骤 3](./03-provider-stream.md)（trait 定义）、[步骤 4](./04-stream-impl.md)（GenaiProvider 实现 + Sink 实现）

---

## 目标

1. **LoopEngine**：持有 `StreamEventSink`，将 `run_inner()` 中的 `provider.chat()` 替换为 `provider.chat_stream()`
2. **agent run 入口**：构造 `RedisStreamSink`（持久化模式）或 `NoopSink`（纯内存模式），传入 LoopEngine

改动量极小——核心循环逻辑零改动，只是换一个方法调用 + 传入 sink。

---

## 模块结构

```
src/agent/
├── loop_engine.rs    ← LoopEngine 持有 sink + chat() → chat_stream()（本步骤修改）
└── mod.rs            ← 构造 sink + 传入 LoopEngine（本步骤修改）
```

---

## 核心定义

### LoopEngine 改造

```rust
use std::sync::Arc;

use crate::agent::provider::{LlmProvider, StreamEventSink};

pub struct LoopEngine {
    provider: Box<dyn LlmProvider>,
    registry: ToolRegistry,
    hooks: HookEngine,
    store: Option<ConversationContext>,
    /// 流式事件 sink（新增）
    event_sink: Arc<dyn StreamEventSink>,
}

impl LoopEngine {
    /// 创建 LoopEngine（签名新增 event_sink 参数）
    pub fn new(
        provider: Box<dyn LlmProvider>,
        registry: ToolRegistry,
        hooks: HookEngine,
        store: Option<ConversationContext>,
        event_sink: Arc<dyn StreamEventSink>,  // ← 新增
    ) -> Self {
        Self { provider, registry, hooks, store, event_sink }
    }

    /// 内层循环——唯一改动点
    async fn run_inner(&self, session: &mut Session) -> anyhow::Result<LoopOutcome> {
        loop {
            let turn = session.budget.turns;

            // ── 新增：更新 sink 的 turn ──
            self.event_sink.set_turn(turn);

            // ── REASON ── LLM 推理（chat → chat_stream）
            let response = self
                .provider
                .chat_stream(                    // ← 唯一改动：chat → chat_stream
                    &session.history,
                    &self.registry.tool_specs(),
                    self.event_sink.as_ref(),    // ← 传入 sink
                )
                .await?;

            // ── 以下代码完全不变 ──
            let assistant_msg = response.to_message();

            if let Some(ref store) = self.store {
                store.save_msg(&assistant_msg, Some(turn as i32)).await?;
            }

            session.append(assistant_msg);
            session.consume_turn(response.cost_usd);

            // ... CAP / 终止判断 / DISPATCH / FEEDBACK 完全不变 ...
        }
    }
}
```

### agent run 入口改造

```rust
use crate::agent::provider::stream_sink::{NoopSink, RedisStreamSink};
use crate::shared::redis::connector as redis_connector;

pub async fn run_loop(
    cfg: &AppConfig,
    conversation_id: Option<i64>,
    user_input: &str,
    max_turns: usize,
) -> anyhow::Result<()> {
    // 1. 构造 Provider
    let provider = provider::build_provider(&cfg.agent.llm)?;

    // 2. 构造工具注册表 + Hook（不变）
    let mut registry = tool::ToolRegistry::new();
    // ... register_builtin_tools ...
    let mut hooks = hook::HookEngine::new();
    // ... register hooks ...

    // 3. 根据 conversation_id 分两条路径
    let outcome = match conversation_id {
        Some(conv_id) => {
            // ── DB 持久化模式 ──

            // 连 DB
            let db = crate::shared::db::connector::connect(&cfg.database).await?;
            let ctx = crate::agent::store::ConversationContext::new(db, conv_id).await?;
            ctx.update_status("running", 0, 0.0).await?;

            // 构造 session
            let session_config = session::SessionConfig { /* 不变 */ };
            let mut session = session::Session::new(
                session_config,
                conv_id,
                ctx.tenant_id(),
                ctx.user_id(),
            );
            session.ensure_workspace().await?;

            // ── 新增：构造 RedisStreamSink ──
            let redis_pool = redis_connector::create_pool(&cfg.redis)?;
            let sink = Arc::new(RedisStreamSink::new(
                redis_pool,
                conv_id,
                session.id.clone(),
            ));

            let engine = loop_engine::LoopEngine::new(
                provider, registry, hooks, Some(ctx), sink,  // ← 新增 sink
            );
            engine.run(&mut session, user_input).await?
        }
        None => {
            // ── 纯内存模式 ──

            let session_config = session::SessionConfig { /* 不变 */ };
            let mut session = session::Session::new_in_memory(session_config, 1, 1);
            session.ensure_workspace().await?;

            // ── 新增：用 NoopSink ──
            let sink = Arc::new(NoopSink);

            let engine = loop_engine::LoopEngine::new(
                provider, registry, hooks, None, sink,  // ← 新增 sink
            );
            engine.run(&mut session, user_input).await?
        }
    };

    // ... 输出结果不变 ...
}
```

---

## 调用关系

```
agent::run_loop
  │
  ├─ 持久化模式:
  │    redis_pool = create_pool(&cfg.redis)
  │    sink = Arc::new(RedisStreamSink::new(pool, conv_id, session_id))
  │
  ├─ 纯内存模式:
  │    sink = Arc::new(NoopSink)
  │
  ▼
LoopEngine::new(provider, registry, hooks, store, sink)
  │
  ▼
LoopEngine::run_inner
  │ sink.set_turn(turn)                         ← 新增
  │ response = provider.chat_stream(history, tools, sink.as_ref())  ← chat → chat_stream
  │
  │ response.to_message() → save_msg → append → consume_turn
  │
  ├─ EndTurn  → return Completed
  ├─ ToolUse  → dispatch_tools → feedback ↺
  └─ Budget   → return BudgetExhausted
```

---

## 设计要点

1. **LoopEngine 的改动仅两行**
   - `self.event_sink.set_turn(turn)`：更新当前轮次
   - `provider.chat(...)` → `provider.chat_stream(..., sink.as_ref())`
   - 循环体的其余所有逻辑（终止判断、工具调度、持久化、预算检查）完全不变
   - 这正是用户要求的「主线流程不变」

2. **为什么 sink 用 Arc\<dyn StreamEventSink\> 而不是 Box？**
   - LoopEngine 的 `run_inner` 是 `&self`（不可变引用），sink 需要跨 await 共享
   - Arc 允许多处共享引用（未来多 agent 编排时，多个 LoopEngine 可能共享一个 sink）
   - `dyn` trait 对象在 Arc 中通过 `as_ref()` 获取 `&(dyn StreamEventSink)`

3. **为什么 NoopSink 用于纯内存模式而不是 Option\<Arc\<dyn\>\>?**
   - 避免在 LoopEngine 中引入 `if let Some(sink)` 的条件分支
   - NoopSink 的 emit 是空操作，零开销
   - LoopEngine 始终调用 `chat_stream`，不需要区分有无 sink

4. **RedisStreamSink 在持久化模式才创建**
   - 纯内存模式没有 conversation_id，也没有 redis 通道的目标
   - 只有持久化模式（Some(conv_id)）才需要 redis 发布
   - RedisStreamSink 持有 session.id 的 clone——此时 session 已创建，id 已确定

5. **现有测试的影响**
   - LoopEngine::new 签名变化（多了一个参数），所有构造 LoopEngine 的测试需补传 sink
   - 测试中统一用 `Arc::new(NoopSink)` 即可
   - run_inner 的测试逻辑不变——因为 chat_stream 的行为与 chat 一致（返回相同的 ProviderResponse）

6. **agent-contract.md 契约更新**
   - 需要将 `LlmProvider` 的 trait 方法表格更新：新增 `chat_stream()` 方法
   - 状态机流转图中的 `provider.chat(history, tools)` 改为 `provider.chat_stream(history, tools, sink)`
   - 删除「流式输出不纳入 trait」的说明，改为「流式输出通过 chat_stream 实现，但 LoopEngine 等待完整响应后才决策」
