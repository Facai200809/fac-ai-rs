# 步骤 6：LoopEngine 集成——组装 / 截断 / with_turn + 入口接线

> 文件：`src/shared/schema/chat.rs`（改）、`src/agent/loop_engine.rs`（改）、
> `src/agent/mod.rs`（改）、`src/test/unit/loop_engine.rs`（改）
> 依赖：[步骤 1](./01-context-module.md)、[步骤 2](./02-context-builder.md)、
> [步骤 3](./03-output-truncator.md)、[步骤 4](./04-store-session-cleanup.md)、
> [步骤 5](./05-configuration.md)

---

## 目标

把三组件接入 LoopEngine 运行时主路径（ADR-002 决策 1/2 的最终落地）：

1. REASON 段（BeforeInference 相位）：记忆加载 → 格式化 → ContextBuilder 组装 + 窗口裁剪
2. FEEDBACK 段（StepEnd/checkpoint 组装期）：工具输出截断后注入
3. 运行时追加消息统一 `.with_turn()`（窗口裁剪按 turn 计数的数据基础）
4. `MASTER_SYSTEM_PROMPT` 精简 + `agent/mod.rs` 两处入口接线（配置 → ContextConfig / SessionConfig）

---

## 模块结构

```
src/shared/schema/chat.rs     ← [改] Message +tool_result_with_content
src/agent/loop_engine.rs      ← [改] +context_builder/+memory_injector/+output_truncator；run_inner 两段改造；消息 with_turn
src/agent/mod.rs              ← [改] MASTER_SYSTEM_PROMPT 精简；构造 ContextConfig；SessionConfig 补 max_context_window
src/test/unit/loop_engine.rs  ← [改] 集成用例（组装生效 / 截断生效 / 窗口裁剪生效）
```

---

## 核心定义

### 6.1 Message 新增构造器（schema/chat.rs）

```rust
// src/shared/schema/chat.rs

impl Message {
    // ... 既有构造器 ...

    /// 工具结果消息（自定义内容——OutputTruncator 截断后注入用）
    pub fn tool_result_with_content(tool_use_id: &str, content: String, is_error: bool) -> Self {
        Self {
            role: MessageRole::Tool,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: tool_use_id.into(),
                content,
                is_error,
            }],
            turn: None,
        }
    }
}
```

> 复用现有 `ContentBlock::ToolResult` 变体，不新增字段、不侵入 `ToolResult`（复用优先）。

### 6.2 LoopEngine 结构体与构造（loop_engine.rs）

```rust
// src/agent/loop_engine.rs

use crate::agent::context::{builder::ContextBuilder, memory_injector::MemoryInjector, truncator::OutputTruncator, ContextConfig};

pub struct LoopEngine {
    provider: Box<dyn LlmProvider>,
    registry: ToolRegistry,
    hooks: HookEngine,
    store: Option<ConversationContext>,
    event_sink: Arc<dyn StreamEventSink>,

    // ── 上下文管理三组件（本步骤新增）──
    /// 上下文组装器（base_prompt + 窗口裁剪）
    context_builder: ContextBuilder,
    /// 记忆格式化器（无 DB 纯函数）
    memory_injector: MemoryInjector,
    /// 工具输出截断器（阈值 + 落盘）
    output_truncator: OutputTruncator,
}

impl LoopEngine {
    /// 创建 LoopEngine
    ///
    /// `ctx_cfg` 聚合上下文管理配置（base_prompt / 窗口 / 记忆条数 / 截断阈值），
    /// 替代 v1 的 4 个散参数（设计要点 1）。
    pub fn new(
        provider: Box<dyn LlmProvider>,
        registry: ToolRegistry,
        hooks: HookEngine,
        store: Option<ConversationContext>,
        event_sink: Arc<dyn StreamEventSink>,
        ctx_cfg: ContextConfig,
    ) -> Self {
        Self {
            provider, registry, hooks, store, event_sink,
            context_builder: ContextBuilder::new(ctx_cfg.base_prompt, ctx_cfg.max_context_window),
            memory_injector: MemoryInjector::new(ctx_cfg.max_warm_records),
            output_truncator: OutputTruncator::new(ctx_cfg.tool_output_max_bytes),
        }
    }
}
```

### 6.3 run_inner REASON 段改造（每轮推理前组装）

```rust
// src/agent/loop_engine.rs —— run_inner() 内，REASON 段（改造后）

let hook_ctx = HookContext {
    session_id: session.id.clone(),
    conversation_id: session.conversation_id,
    turn,
};

let mut req = InferenceRequest {
    history: session.history.clone(),
    tools: self.registry.tool_specs(),
};

// ── 上下文组装（BeforeInference 相位，每轮刷新，ADR-002 决策 1/2）──
let injection = if let Some(ref store) = self.store {
    // DB 模式：记忆查询下沉 store → 格式化
    let bundle = store.load_memories(session.user_id, "user").await?;
    self.memory_injector.format(&bundle.cold, &bundle.warm)
} else {
    // 纯内存模式：无记忆注入
    MemoryInjection::default()
};
// 组装 system_prompt + 替换 system 消息 + 窗口裁剪（作用于 req 视图，不触碰 Session）
self.context_builder.apply(session, &mut req, &injection);

// 既有 hook 相位（仍可继续修改 req 视图，向后兼容）
let _ = self.hooks.run_before_inference(&hook_ctx, &mut req).await;

let mut response = self
    .provider
    .chat_stream(&req.history, &req.tools, self.event_sink.as_ref())
    .await?;

self.hooks
    .run_after_inference(&hook_ctx, &mut response)
    .await
    .map_err(anyhow::Error::msg)?;
```

### 6.4 run_inner FEEDBACK 段改造（截断后注入 + 消息带 turn）

```rust
// src/agent/loop_engine.rs —— run_inner() 内，FEEDBACK 段（改造后）

// ── FEEDBACK ── 工具结果注入上下文（截断在注入前统一处理，StepEnd 组装期）
for result in &tool_results {
    // 截断：超阈值落盘 + 占位符；未超限原样返回（含降级路径，不阻断 loop）
    let truncated = self
        .output_truncator
        .truncate(&result.tool_name, &result.content, &session.workspace);

    // 用截断后文本构造 tool_result 消息，并标记所属轮次（窗口裁剪依据）
    let msg = Message::tool_result_with_content(
        &result.tool_use_id,
        truncated.text,
        result.is_error,
    )
    .with_turn(turn as i32);

    delta_messages.push((msg.clone(), Some(turn as i32)));
    session.append(msg);
}
```

### 6.5 运行时消息 with_turn 补齐（窗口裁剪数据基础）

| 追加点（loop_engine.rs） | 现状 | 改造 |
|:---|:---|:---|
| run_inner REASON：`assistant_msg = response.to_message()` | 无 turn | `.with_turn(turn as i32)`（delta 元组已带 turn，补 Session 侧） |
| run_inner FEEDBACK：tool_result 消息 | 无 turn | 见 6.4（`with_turn`） |
| consume_and_replay 三分支（Replay / UseResult / Cancel）注入的 tool_result | 无 turn | `.with_turn(turn as i32)`（恢复重放消息同样入窗） |
| run() 注入的用户输入（seed_messages） | turn=None | **保持 None**（属于"即将进行的轮次"，裁剪时无条件保留，见步骤 2 设计要点 3） |

### 6.6 MASTER_SYSTEM_PROMPT 精简（agent/mod.rs）

```rust
// src/agent/mod.rs —— 原静态工具清单从 base_prompt 剥离（清单改由 ContextBuilder 动态生成）

const MASTER_SYSTEM_PROMPT: &str = "\
你是一个通用任务智能体。你可以使用工具完成用户的任务。\n\
\n\
原则：\n\
1. 大数据处理用 run_script，不要试图全量读入\n\
2. 任务完成后必须调用 finish\n\
3. 缺少必要信息时调用 ask_user 而非猜测\n\
";
// ↑ 删除 "可用工具包括：\n- run_script：...\n- ask_user：..." 静态清单段
```

### 6.7 入口接线（agent/mod.rs）

```rust
// src/agent/mod.rs —— 两处构造点同步（run_loop 纯内存分支 + build_persistent_engine）

// 1. 组装上下文配置（AgentConfig → ContextConfig，步骤 5 定义映射）
let ctx_cfg = context::ContextConfig {
    base_prompt: MASTER_SYSTEM_PROMPT.to_string(),
    max_context_window: cfg.agent.max_context_window,
    max_warm_records: cfg.agent.max_warm_records,
    tool_output_max_bytes: cfg.agent.tool_output_max_bytes,
};

// 2. SessionConfig 补窗口参数（此前靠 Default 兜底 20）
let session_config = session::SessionConfig {
    system_prompt: MASTER_SYSTEM_PROMPT.to_string(),
    workspace_root: PathBuf::from(&cfg.agent.workspace),
    max_turns,
    max_cost_usd: cfg.agent.max_cost_usd,
    tool_timeout_secs: cfg.agent.tool_timeout_secs,
    max_context_window: cfg.agent.max_context_window,   // ← 新增：窗口参数进 Session（load_checkpoint 用）
    ..Default::default()
};

// 3. LoopEngine::new 增加 ctx_cfg 参数（两处调用点）
let engine = loop_engine::LoopEngine::new(provider, registry, hooks, Some(ctx), sink, ctx_cfg);
```

---

## 调用关系（改造后完整链路）

```
agent::run_loop(cfg, conversation_id, user_input)
│
├─ 构造 provider / registry / hooks / ctx_cfg / session_config（max_context_window 进 Session）
│
├─ build_persistent_engine → LoopEngine::new(..., ctx_cfg)  （纯内存分支同构）
│
├─ engine.run(session, user_input)
│     ├─ load_checkpoint → restore_from_snapshot            （加载链路唯一化，plan 04 既有）
│     ├─ consume_and_replay → replay 消息 .with_turn()      （6.5 补齐）
│     └─ run_inner:
│           loop {
│             REASON:
│               ├─ store.load_memories → MemoryInjector::format   （每轮刷新）
│               ├─ ContextBuilder::apply → system_prompt + trim_to_window（视图裁剪）
│               ├─ hooks.run_before_inference                    （既有 hook 兼容）
│               ├─ provider.chat_stream(&req.history, &req.tools)
│               └─ hooks.run_after_inference
│             assistant_msg.with_turn(turn)
│             ├─ 终止判断（EndTurn / Budget / 非 ToolUse → persist_step 返回）
│             ├─ dispatch_tools → (results, execs)
│             ├─ 挂起检测 → persist_step(waiting) 返回
│             └─ FEEDBACK:
│                   ├─ OutputTruncator::truncate(content, workspace)   （超限落盘 + 占位符）
│                   ├─ Message::tool_result_with_content(...).with_turn(turn)
│                   ├─ session.append + delta_messages.push
│                   └─ persist_step → store.checkpoint（唯一写入口，落盘截断后文本）
│           }
```

---

## 设计要点

1. **`ContextConfig` 聚合替代 v1 四个散参数**：`LoopEngine::new` 若再加
   base_prompt / max_context_window / max_warm_records / tool_output_max_bytes 四个散参数
   将膨胀到 9 个；聚合为语义内聚的配置结构体（步骤 1 设计要点 5），签名只加一个参数。

2. **组装在 `run_before_inference` 之前执行**：ContextBuilder 与既有 BeforeInference hooks
   顺序约定——先"基座组装"（记忆 + 工具清单 + 窗口），后"策略 hook"（Audit/DoomLoop 等可
   在基座上继续修改 req）。顺序固定，避免 hook 叠加时互相覆盖。

3. **每轮刷新而非 run 开头一次性组装**（ADR-002 决策 2）：工具结果回流后，下一轮
   `last_user_message` / 窗口裁剪 / 记忆（若被工具写入）立即生效；v1 的一次性组装在
   工具循环中会产生过期上下文。

4. **消息 with_turn 是窗口裁剪的数据基础**：`trim_to_window`（步骤 2）按 `Message.turn`
   计数 distinct turn。run 内追加的 assistant / tool_result / replay 消息必须带 turn，
   否则视为 None 消息全部保留，裁剪失效。用户输入保持 None（本轮新注入，属最新上下文）。

5. **截断不改变审计语义**：`ToolExecRecord.result_summary` 仍取 `ToolResult.content`
   原始值（checkpoint 内自截断 4KB），与注入消息的截断文本解耦——审计记录完整输出摘要，
   消息内容受控。二者职责不同，互不干扰。

6. **纯内存模式行为对齐**：store=None 时记忆注入为空（`MemoryInjection::default()`）、
   截断照常落盘到 tmp workspace、窗口裁剪照常生效——测试与生产行为一致，无分支降级。

7. **MASTER_SYSTEM_PROMPT 精简的连带影响**：`agent/mod.rs` 与 `cli` 若引用
   `MASTER_SYSTEM_PROMPT` 的静态工具清单文本做展示，不受影响（常量本身保留，仅内容精简）；
   工具能力描述改由 `build_tool_section` 从注册表动态生成，注册表即真相源。

---

## 测试（`src/test/unit/loop_engine.rs`，复用既有 DemoProvider 与内存 Session 模式）

- 组装生效：注册含描述的工具 + 预置冷/温记忆记录（注入器输出非空）→ 单轮推理后
  `req.history` 首条 system 含工具名与记忆段落（可经 before_inference hook 观察或
  断言 provider 收到的 history）
- 截断生效：注册一个输出 > 阈值的工具（阈值经 ContextConfig 调小，如 512 字节）→
  tool_result 消息文本含占位符，workspace 下生成落盘文件
- 窗口裁剪生效：`max_context_window = 2` + 多轮工具循环 → 每轮请求视图只含最近 2 个
  distinct turn（经 before_inference hook 观察）
- 既有用例全量通过（EndTurn / Budget / ToolUse / 挂起 / 恢复重放）

## 验收命令

```bash
cargo build -p mas
cargo test -p mas -- unit::context:: unit::session:: unit::loop_engine:: unit::config:: --nocapture
# 运行时主路径仍无散落写入口（应无输出）
grep -rn -E "\.save_msg\(|\.update_status\(|\.save_tool_execution\(" src/agent/loop_engine.rs
```
