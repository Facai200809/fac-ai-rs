# 步骤 2：LoopEngine 首轮 batch 集成

> 文件：`src/agent/loop_engine.rs`
> 依赖：[步骤 1](./01-title-generator.md)（调用 `title::generate_title`）

---

## 目标

在 `LoopEngine::run_core` 的首轮 batch 边界处，触发一次标题生成并持久化到 `conversation.title`。仅在持久化模式 + 首次用户输入（batch == 1）时执行，失败不阻断主循环。

---

## 模块结构

```
src/agent/
├── mod.rs          ← 已在步骤 1 登记 `pub mod title;`
└── loop_engine.rs  ← 本步骤改动（run_core + 新增私有方法）
```

---

## 核心定义

`run_core` 中 batch 边界处（现有 `session.start_batch()` 之后）追加触发：

```rust
// ── batch 边界（ADR-006 唯一触发点，修订 2026-08-11）──
let has_input = !effective_input.is_empty();
if has_input {
    session.start_batch();

    // ── 首轮 batch 自动标题（ADR-023）──
    // 仅持久化模式 + 首个 batch（首次用户输入）触发一次；失败 warn 不阻断。
    if self.store.is_some() && session.budget.batch == 1 {
        self.generate_and_persist_title(effective_input).await;
    }
}
```

新增私有方法（放在 `emit_event` 附近，与其他私有辅助方法相邻）：

```rust
/// 首轮 batch 开始时生成并持久化对话标题（ADR-023，旁路动作，失败不阻断）
///
/// 标题生成与写入均为 best-effort：任一失败仅 `warn!` 日志，不影响主循环。
async fn generate_and_persist_title(&self, user_input: &str) { ... }
```

`generate_and_persist_title` 伪代码：

```rust
let title = match title::generate_title(self.provider.as_ref(), user_input).await {
    Ok(t) => t,
    Err(e) => {
        tracing::warn!(error = %format!("{e:#}"), "标题生成失败，跳过");
        return;
    }
};
if let Some(ref store) = self.store {
    if let Err(e) = store.update_title(&title).await {
        tracing::warn!(error = %format!("{e:#}"), "标题写入失败，跳过");
    } else {
        tracing::info!(title = %title, "首轮 batch 自动标题已更新");
    }
}
```

---

## 调用关系

```
LoopEngine::run()
        │  emit StreamStart
        ▼
run_core(session, effective_input)
        │  has_input → session.start_batch()
        │  batch == 1 && store.is_some()
        ▼
generate_and_persist_title(effective_input)
        │
        ├─► title::generate_title(provider, input) ──► provider.chat(独立历史, [])  （非流式，无 sink）
        │
        └─► store.update_title(&title)                （conversation.title，旁路，不写消息/工具表）
        │
        ▼
（继续原流程：挂起恢复 → append 用户消息 → MCP 装配 → run_inner）
```

关键点：标题生成发生在 `RUN_STARTED`（StreamStart）之后、首个消息事件之前；整个过程不调用 `emit_event`，不产生任何 SSE 事件。

---

## 设计要点

1. **触发条件三元组**：`has_input && store.is_some() && batch == 1`。`batch == 1` 保证「仅首个 batch」；`store.is_some()` 保证「仅持久化模式」（纯内存/测试模式不触发，避免无 DB 可写）；`has_input` 复用既有判断，避免 resume 空输入路径误触发（resume 走 `run(session, "")`，`has_input` 为 false，且不 `start_batch`）。
2. **best-effort 不阻断**：标题是增强能力，生成失败（LLM 报错）或写入失败（DB 异常）都不应影响主循环，因此方法返回 `()` 内部 `warn!` 兜底，与「审计写入不阻塞 loop」既有风格一致。
3. **旁路不落表**：只调 `store.update_title`（单列 UPDATE），不构造 `CheckpointDelta`、不写 message/tool_execution——从实现上落实 ADR-023「不进 messages 和 tool_executions 表」。
4. **不发事件**：`generate_and_persist_title` 内部无任何 `emit_event` 调用，天然满足「AG-UI 无合适事件就不发 SSE」。
5. **复用 update_title**：`ConversationContext::update_title` 已存在（`store.rs`），直接复用，无需新增 DB 层方法或 Entity 改动。
