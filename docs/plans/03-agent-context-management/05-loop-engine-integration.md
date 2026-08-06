# 步骤 5：LoopEngine 集成——配置 + 注入 + 改造 run_inner

> 文件：`src/shared/config/loader.rs`（改）、`src/agent/loop_engine.rs`（改）、`src/agent/mod.rs`（改）、`src/agent/session.rs`（微调）
> 依赖：[步骤 1](./01-session-extension.md)、[步骤 2](./02-context-builder.md)、[步骤 3](./03-memory-injector.md)、[步骤 4](./04-output-truncator.md)

---

## 目标

将 ContextBuilder / MemoryInjector / OutputTruncator 注入 LoopEngine，改造 `run_inner` 流程：动态 system_prompt + 冷/温记忆注入 + 工具输出截断 + 滑动窗口 + 历史恢复。

---

## 模块结构

```
src/shared/config/loader.rs      ← [改] AgentConfig +3 字段，AppConfig.validate() 新增
src/agent/loop_engine.rs         ← [改] +context_builder, +truncator, 重写 run_inner
src/agent/mod.rs                 ← [改] run_loop 传入新配置 + 区分新建/恢复会话
src/agent/session.rs             ← [微调] new() 增加 user_message 参数
```

---

## 核心定义

### 5.1 AgentConfig 新增字段

```rust
// src/shared/config/loader.rs

pub struct AgentConfig {
    pub mcp_enable: bool,
    pub skill_enable: bool,
    pub a2a_enable: bool,
    pub workspace: String,
    pub deno_path: String,
    pub llm: LlmConfig,
    pub max_cost_usd: f64,
    pub tool_timeout_secs: u64,

    // ── 新增（步骤 5）──
    /// 滑动窗口大小（热区保留的最大 turn 数），默认 20
    #[serde(rename = "max-context-window")]
    pub max_context_window: usize,
    /// 温记忆最大注入条数，默认 10
    #[serde(rename = "max-warm-records")]
    pub max_warm_records: usize,
    /// 单次工具输出最大字节数，超出截断，默认 51200（50KB）
    #[serde(rename = "tool-output-max-bytes")]
    pub tool_output_max_bytes: usize,
}

// Default for AgentConfig 的缺失字段在 config.example.toml 中补充
```

同步更新三处：
- `src/shared/config/loader.rs` 结构体
- `config.toml` 生产配置
- `config.example.toml` 示例配置
- `AppConfig::validate()` 中校验 `max_context_window > 0`, `max_warm_records > 0`, `tool_output_max_bytes > 0`

### 5.2 LoopEngine 结构体变更

```rust
// src/agent/loop_engine.rs

pub struct LoopEngine {
    provider: Box<dyn LlmProvider>,
    registry: ToolRegistry,
    hooks: HookEngine,
    store: Option<ConversationContext>,
    event_sink: Arc<dyn StreamEventSink>,

    // ── 新增 ──
    /// 上下文组装器（base_prompt 模板 + 工具清单格式化）
    context_builder: ContextBuilder,
    /// 工具输出截断器（阈值 + 落盘）
    output_truncator: OutputTruncator,
    /// 记忆注入配置（仅 max_warm_records，DB 连接从 store 获取）
    max_warm_records: usize,
    /// 滑动窗口大小（传给 enforce_window）
    max_context_window: usize,
}

impl LoopEngine {
    pub fn new(
        provider: Box<dyn LlmProvider>,
        registry: ToolRegistry,
        hooks: HookEngine,
        store: Option<ConversationContext>,
        event_sink: Arc<dyn StreamEventSink>,
        // ── 新增参数 ──
        base_prompt: String,          // MASTER_SYSTEM_PROMPT 或自定义
        max_context_window: usize,    // 默认 20
        max_warm_records: usize,      // 默认 10
        tool_output_max_bytes: usize, // 默认 51200
    ) -> Self {
        Self {
            provider, registry, hooks, store, event_sink,
            context_builder: ContextBuilder::new(base_prompt),
            output_truncator: OutputTruncator::new(tool_output_max_bytes),
            max_warm_records,
            max_context_window,
        }
    }

    // run() 方法保持不变（追加 user_msg → run_inner）
    // run_inner() 完全重写（见 5.3）
}
```

### 5.3 run_inner 改造

```rust
// src/agent/loop_engine.rs

impl LoopEngine {
    /// 内层循环——上下文管理版
    async fn run_inner(
        &self,
        session: &mut Session,
    ) -> anyhow::Result<LoopOutcome> {
        // ════════════════════════════════════════════════════════
        // 阶段 1：组装 system_prompt + 注入记忆
        // ════════════════════════════════════════════════════════

        let (cold_section, warm_section) = if let Some(ref store) = self.store {
            // DB 模式：通过 MemoryInjector 加载冷/温记忆
            let injector = MemoryInjector::new(
                store.db().clone(),
                self.max_warm_records,
            );
            let memory = injector.inject(session.tenant_id, session.user_id).await?;
            (memory.cold_section, memory.warm_section)
        } else {
            // 纯内存模式：无记忆注入
            (None, None)
        };

        // 动态组装 system_prompt
        let system_prompt = self.context_builder.build(
            &self.registry.tool_specs(),
            cold_section.as_deref(),
            warm_section.as_deref(),
            Some(session.last_user_message()),
        );
        session.set_system_prompt(&system_prompt);

        // ════════════════════════════════════════════════════════
        // 阶段 2：注入当前用户消息
        // ════════════════════════════════════════════════════════

        // run() 已经调用了 session.append(user_msg)，run_inner 不需要重复添加
        // 但如果 run() 还没有调用（直接走 run_inner），这里需要处理
        // 当前流程：run() 追加 user_msg → run_inner()，所以 run_inner 不需要再追加

        // ════════════════════════════════════════════════════════
        // 阶段 3：主循环
        // ════════════════════════════════════════════════════════

        loop {
            let turn = session.budget.turns;
            self.event_sink.set_turn(turn);

            // ── REASON ── LLM 推理（流式）
            let response = self.provider
                .chat_stream(
                    &session.history,
                    &self.registry.tool_specs(),
                    self.event_sink.as_ref(),
                )
                .await?;

            let assistant_msg = response.to_message().with_turn(turn as i32);

            // 持久化 + 注入
            if let Some(ref store) = self.store {
                store.save_msg(&assistant_msg, Some(turn as i32)).await?;
            }
            session.append(assistant_msg);
            session.consume_turn(response.cost_usd);

            // ── 终止判断（与现有代码一致）──
            if response.stop_reason == StopReason::EndTurn { ... }
            if session.is_budget_exhausted() { ... }
            if response.stop_reason != StopReason::ToolUse { ... }

            // ── DISPATCH + FEEDBACK ──
            let ctx = session.tool_context();
            let tool_results = self.dispatch_tools(&response.tool_calls, &ctx, turn).await?;

            for result in &tool_results {
                // ── 工具输出截断（新增）──
                let truncated = self.output_truncator.truncate(
                    &result.tool_name,
                    &result.truncated_content,   // ToolResult 新增字段？
                    &session.workspace,
                );

                // 构造 tool_result message（用截断后的文本）
                let msg = Message::tool_result_with_content(
                    &result.tool_use_id,
                    &truncated.text,
                    result.is_error,
                ).with_turn(turn as i32);

                if let Some(ref store) = self.store {
                    store.save_msg(&msg, Some(turn as i32)).await?;
                }
                session.append(msg);
            }

            // ── 滑动窗口兜底（新增）──
            session.enforce_window(self.max_context_window);

            // ── 终止工具检查（与现有代码一致）──
            // finish / ask_user → break
        }
    }
}
```

### 5.4 ToolResult 微调

```rust
// src/shared/schema/chat.rs

pub struct ToolResult {
    pub tool_use_id: String,
    pub content: String,           // 已有：返回给 LLM 的文本内容
    pub is_error: bool,            // 已有
    // ── 新增 ──
    /// 工具原始输出（未截断），供 OutputTruncator 处理。
    /// 与 content 的差异仅存在于 content 已被调用方截断的场景。
    /// 当 content == raw_output 时表示未截断。
    pub raw_output: Option<String>,
}
```

**设计理由**：现有 `ToolResult.content` 是工具返回给 LLM 的内容，部分工具（如内置的 `search`/`read_file`）已对输出做了限制。如果 `content` 已经被工具自身截断，OutputTruncator 不应二次截断。新增 `raw_output` 让工具选择性地暴露原始输出：`None` 表示 `content` 即为完整输出（不需要截断），`Some(raw)` 表示存在原始大文本需要截断处理。

### 5.5 agent/mod.rs 入口流程改造

```rust
// src/agent/mod.rs

pub async fn run_loop(
    cfg: &AppConfig,
    conversation_id: Option<i64>,
    user_input: &str,
    max_turns: usize,
) -> anyhow::Result<()> {
    let provider = provider::build_provider(&cfg.agent.llm)?;
    let mut registry = tool::ToolRegistry::new();
    let deno_path = PathBuf::from(&cfg.agent.deno_path);
    tool::builtin::register_builtin_tools(&mut registry, &deno_path);

    let mut hooks = hook::HookEngine::new();
    hooks.register(Arc::new(hook::AuditHook));
    hooks.register(Arc::new(hook::DoomLoopHook::new(10, 5)));

    let session_config = session::SessionConfig {
        system_prompt: MASTER_SYSTEM_PROMPT.to_string(),
        workspace_root: PathBuf::from(&cfg.agent.workspace),
        max_turns,
        max_cost_usd: cfg.agent.max_cost_usd,
        tool_timeout_secs: cfg.agent.tool_timeout_secs,
        max_context_window: cfg.agent.max_context_window,  // ← 从配置传入
        ..Default::default()
    };

    let outcome = match conversation_id {
        Some(conv_id) => {
            let db = crate::shared::db::connector::connect(&cfg.database).await?;
            let ctx = crate::agent::store::ConversationContext::new(db, conv_id).await?;
            ctx.update_status("running", 0, 0.0).await?;

            // ── 区分新建 / 恢复会话 ──
            // 判断逻辑：如果 chat_messages 中已有该 conversation 的记录 → 恢复
            //          否则 → 新建
            let mut session = if ctx.has_messages().await? {
                session::Session::load_from_db(
                    session_config, conv_id, ctx.tenant_id(), ctx.user_id(), ctx.db(),
                ).await?
            } else {
                session::Session::new(session_config, conv_id, ctx.tenant_id(), ctx.user_id())
            };
            session.ensure_workspace().await?;

            let redis_pool = redis_connector::create_pool(&cfg.redis)?;
            let sink = Arc::new(provider::RedisStreamSink::new(
                redis_pool, conv_id, session.id.clone(),
            ));

            let engine = loop_engine::LoopEngine::new(
                provider, registry, hooks, Some(ctx), sink,
                MASTER_SYSTEM_PROMPT.to_string(),          // base_prompt
                cfg.agent.max_context_window,              // 滑动窗口
                cfg.agent.max_warm_records,                // 温记忆上限
                cfg.agent.tool_output_max_bytes,           // 截断阈值
            );
            engine.run(&mut session, user_input).await?
        }
        None => {
            // ── 纯内存模式：无 DB，无记忆注入 ──
            let mut session = session::Session::new_in_memory(session_config, 1, 1);
            session.ensure_workspace().await?;
            let sink = Arc::new(provider::NoopSink);

            let engine = loop_engine::LoopEngine::new(
                provider, registry, hooks, None, sink,
                MASTER_SYSTEM_PROMPT.to_string(),
                cfg.agent.max_context_window,
                cfg.agent.max_warm_records,
                cfg.agent.tool_output_max_bytes,
            );
            engine.run(&mut session, user_input).await?
        }
    };

    // 输出结果（与现有代码一致）
    ...
}
```

### 5.6 ConversationContext 新增方法

```rust
// src/agent/store.rs

impl ConversationContext {
    // ... 已有 new / tenant_id / user_id / db / save_msg / save_tool_execution / update_status

    /// 检查该 conversation 是否已有消息记录（用于判断新建 vs 恢复）
    pub async fn has_messages(&self) -> anyhow::Result<bool> {
        // SELECT COUNT(*) FROM chat_messages WHERE conversation_id = $1
        // → count > 0
        ...
    }

    /// 获取 DB 连接引用（供 MemoryInjector 使用）
    pub fn db(&self) -> &DatabaseConnection {
        &self.db
    }
}
```

---

## 调用关系

```
agent::run_loop(cfg, conversation_id, user_input)
│
├─ 构造 provider / registry / hooks / session_config
│
├─ conversation_id == Some:
│   ├─ ConversationContext::new(db, conv_id)           ← 持久化句柄
│   │
│   ├─ ctx.has_messages()?
│   │   ├─ true  → Session::load_from_db(...)          ← 步骤 1：从 DB 加载历史
│   │   └─ false → Session::new(...)                   ← 新建空会话
│   │
│   ├─ LoopEngine::new(
│   │     ..., Some(ctx),                              ← store=Some
│   │     MASTER_SYSTEM_PROMPT,                        ← base_prompt
│   │     cfg.agent.max_context_window,                ← 滑动窗口 N
│   │     cfg.agent.max_warm_records,                  ← 温记忆上限
│   │     cfg.agent.tool_output_max_bytes,             ← 截断阈值
│   │  )
│   │
│   └─ engine.run(session, user_input)
│         │
│         ├─ append(user_msg) → history
│         └─ run_inner():
│               ├─ MemoryInjector::inject()            ← 步骤 3：加载冷/温记忆
│               ├─ ContextBuilder::build()             ← 步骤 2：组装 system_prompt
│               ├─ session.set_system_prompt()         ← 步骤 1：替换 [0]
│               │
│               └─ while loop:
│                     ├─ LLM chat_stream
│                     ├─ dispatch_tools
│                     │    └─ for result:
│                     │         output_truncator.truncate()  ← 步骤 4：截断
│                     │         session.append(truncated_msg)
│                     │
│                     ├─ session.enforce_window(N)     ← 步骤 1：滑动窗口
│                     └─ ...
│
└─ conversation_id == None: 纯内存模式，store=None，MemoryInjector 不构造
```

---

## 设计要点

1. **`has_messages()` 判断新建 vs 恢复**：不依赖调用方传入 `is_new` 标志，而是从 DB 中实际查询。这避免了调用方传错标志导致的数据不一致（如把已有 dialog 当新建覆盖历史）。

2. **LoopEngine::new 参数膨胀的处理**：新参数有 4 个且都是配置值。当前用参数直传——如果未来参数继续增加超过 6 个，考虑引入 `LoopConfig` 结构体聚合。但当前 4 个新增参数没有语义耦合（一个是 prompt 模板、一个是窗口大小、一个是温记忆限制、一个是截断阈值），强扭成 Config 结构体反而增加间接层。保持直传。

3. **`raw_output` 的语义**：`None` 表示 content 即为完整输出（工具自身已处理或输出本身短小）。`Some(raw)` 表示存在长原始输出，OutputTruncator 应基于 `raw` 做截断，然后用截断结果覆盖 `content`。避免对已截断内容二次截断。

4. **`with_turn()` builder 模式**：每个消息追加到 session 前调用 `.with_turn(turn as i32)` 设置所属轮次。这替代了现有代码中 `store.save_msg(&msg, Some(turn as i32))` 的双轨传参（msg 和 turn 分开传）——现在 turn 内嵌在 Message 上，`save_msg` 内部可以从 `msg.turn` 读取。

5. **纯内存模式的记忆降级**：当 `store` 为 `None` 时，MemoryInjector 不构造，`cold_section` / `warm_section` 直接传 `None` 给 ContextBuilder。纯内存模式下的会话无法访问冷/温记忆——这是预期行为，因为纯内存模式本来就不连 DB。
