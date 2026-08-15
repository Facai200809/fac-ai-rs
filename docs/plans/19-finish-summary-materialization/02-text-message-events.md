# 步骤 2：TEXT_MESSAGE 三段式事件发布

> 文件：`src/agent/loop_engine.rs`
> 依赖：[步骤 1](./01-finish-path-checkpoint-materialize.md)（终止块已落库 + 物化消息，本步骤在 `return` 前补发事件）

---

## 目标

物化 summary 消息**同步**发布标准 `TEXT_MESSAGE_START → TEXT_MESSAGE_CONTENT → TEXT_MESSAGE_END` 三段式事件（独立 UUID messageId），复用 `stream_sink` 既有翻译链路，**零新 wire 事件类型**，使前端实时拿到最终文本、与 DB 历史同源。

---

## 模块结构

```
src/agent/
└── loop_engine.rs        ← 新增 emit_text_message 辅助方法；终止块在 return 前调用
```

---

## 核心定义

### 新增辅助方法（LoopEngine impl 内）

```rust
/// 发布一条完整文本消息的 TEXT_MESSAGE_START → CONTENT → END 事件序列
///
/// - 分配独立 message_id（UUID），返回该 id（供调用方关联，当前无 DB 关联，对齐 Provider 行为）
/// - 经 self.emit_event 发布（复用 provider::emit_event 的重试策略：Start/End 关键事件重试、Delta 不重试）
/// - 供 finish 物化等「非 Provider 流式产出」的完整文本事件发布复用（Provider 流式路径不受影响）
async fn emit_text_message(&self, text: &str) -> String {
    let message_id = Uuid::new_v4().to_string();
    // 1. self.emit_event(AgentStreamEvent::TextStart { message_id, meta: None })
    // 2. self.emit_event(AgentStreamEvent::TextDelta { message_id, delta: text })
    // 3. self.emit_event(AgentStreamEvent::TextEnd { message_id, whole: Some(text) })
    { ... }
}
```

### 终止工具块（在步骤 1 基础上追加事件发布）

```rust
if !text.is_empty() {
    let truncated = self.output_truncator.truncate(&call.name, &text, &session.workspace);
    let msg = Message::assistant_text(truncated.text.clone())
        .with_coord(batch as i32, turn as i32);

    // ADR-027 决策 3：物化消息走既有 TEXT_MESSAGE 三段式（独立 messageId，零新事件类型）
    self.emit_text_message(&truncated.text).await;

    delta_messages.push((msg.clone(), Some(batch as i32), Some(turn as i32)));
    session.append(msg);
}
```

> 注：步骤 1 的 `materialize_finish_summary` 与步骤 2 的 `emit_text_message` 在最终实现中会合并到同一终止块；
> 为避免截断文本被重复计算，建议编码时让 `materialize_finish_summary` 返回 `(Message, String)`（消息 + 截断文本），
> `emit_text_message` 复用同一份截断文本。本计划按步骤拆写，编码阶段以「同源一份文本」为准。

---

## 调用关系

```
终止工具块（run_inner）
   │  summary 非空
   ├─ output_truncator.truncate("finish", summary, workspace)   ← 截断（与步骤 1 消息同源）
   ├─ emit_text_message(截断文本)
   │     └─ self.emit_event(TextStart) ──→ stream_sink → TEXT_MESSAGE_START
   │     └─ self.emit_event(TextDelta) ──→ stream_sink → TEXT_MESSAGE_CONTENT
   │     └─ self.emit_event(TextEnd)   ──→ stream_sink → TEXT_MESSAGE_END
   └─ persist_step(...)                                        ← 物化消息落库（步骤 1）
```

最终 wire 事件序（finish 路径）：

```
RUN_STARTED
  → TOOL_CALL_START(finish) → TOOL_CALL_ARGS → TOOL_CALL_END
  → TOOL_CALL_RESULT
  → TEXT_MESSAGE_START → TEXT_MESSAGE_CONTENT → TEXT_MESSAGE_END   ← 新增
  → RUN_FINISHED { outcome: Success }
```

---

## 设计要点

1. **零新 wire 事件类型（ADR-012 红线）**：复用既有 `TextStart/TextDelta/TextEnd` 语义事件，`stream_sink::RunState::on_event` 已将它们翻译为 `TEXT_MESSAGE_START/CONTENT/END`（无需改 `shared/schema/agui.rs`、无需改 `stream_sink.rs`）。事件 type 均为官方 `SCREAMING_SNAKE_CASE`。

2. **独立 UUID messageId（与 Provider 一致）**：Provider 流式文本的 messageId 是 `Uuid::new_v4()`，与 DB 雪花 id 无关联（既有 EndTurn 路径即如此）。物化消息沿用同一约定——messageId 独立、不与 finish 的 tool_use_id 纠缠（ADR-027 备选方案 D 被否的原因之一）。DB 侧物化消息仍用雪花 id 由 `base::next_id()` 生成，二者分工不变。

3. **事件与落库同源同一份文本**：`emit_text_message` 的载荷 = 物化消息的 `truncated.text`，杜绝「事件有、库里没有」（本次事故形态）与「库里有、事件没有」两种不一致（ADR-018 单一数据源精神）。编码阶段须保证截断只算一次、复用同一 String。

4. **发布时序在 `persist_step` 之前**：事件先发、消息后落，与 EndTurn 路径「Provider 发完 TextEnd 后 LoopEngine 落库」的时序观感一致；即使 `persist_step` 失败（`?` 上抛走 Failed 兜底），前端也已在流上看到最终文本，体验不回退。

5. **空 summary 不发事件**：`text.is_empty()` 时不调 `emit_text_message`（对齐 ADR-027 决策 4，与步骤 1 跳过物化同条件）。

6. **复用 `emit_event` 而非直调 sink**：`self.emit_event` 委托 `provider::emit_event`，自动获得「Delta warn 不重试 / 关键事件重试 3 次」策略，与 Provider 全路径一致，不新造发布逻辑。
