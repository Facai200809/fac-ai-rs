# 步骤 1：终止路径落库补全 + summary 物化消息

> 文件：`src/agent/loop_engine.rs`
> 依赖：无

---

## 目标

重写 `run_inner` 末尾的「终止工具检查」块：在检测到 `finish` 等终止工具后、`return Completed` 之前，补执行一次 StepEnd checkpoint（finish 轮 assistant + tool_result 全量落库），并将非空 `summary` 物化为一条独立的 assistant text 消息（与 finish 轮同坐标、同事务）。

---

## 模块结构

```
src/agent/
└── loop_engine.rs        ← 终止工具检查块（当前 L930~L944）重写；新增 materialize_finish_summary 辅助方法
```

---

## 核心定义

### 现状（bug 根源，需替换）

```rust
// ── 终止工具检查 ──
// finish 等终止工具调用后直接结束循环（最终状态由 run() 末尾 checkpoint）
for call in &response.tool_calls {
    if let Some(tool) = self.registry.get(&call.name) {
        if tool.is_terminal() {
            let text = tool_results
                .iter()
                .find(|r| r.tool_use_id == call.id)
                .map(|r| r.content.clone())
                .unwrap_or_default();
            tracing::info!(tool = %call.name, "终止工具触发，循环结束");
            return Ok(LoopOutcome::Completed { text });   // ← 直接 return：delta_messages 丢弃、无物化
        }
    }
}
```

### 目标（伪代码，函数体 `{ ... }` 占位）

```rust
// ── 终止工具检查（ADR-027：落库 + 物化）──
for call in &response.tool_calls {
    if let Some(tool) = self.registry.get(&call.name) {
        if tool.is_terminal() {
            let text = tool_results
                .iter()
                .find(|r| r.tool_use_id == call.id)
                .map(|r| r.content.clone())
                .unwrap_or_default();
            tracing::info!(tool = %call.name, "终止工具触发，循环结束");

            // summary 非空 → 物化独立 assistant text 消息（ADR-027 决策 2/4）
            if !text.is_empty() {
                let msg = self.materialize_finish_summary(&text, batch, turn).await?;
                delta_messages.push((msg.clone(), Some(batch as i32), Some(turn as i32)));
                session.append(msg);
            }

            // StepEnd checkpoint：finish 轮 assistant + tool_result（+ 物化消息）全量落库
            // status = "running"（与 EndTurn 路径一致）；最终 "completed" 由 run_core 末尾 checkpoint 落
            self.persist_step(session, delta_messages, delta_execs, "running", None).await?;

            return Ok(LoopOutcome::Completed { text });
        }
    }
}
```

### 新增辅助方法（LoopEngine impl 内）

```rust
/// finish summary 物化为一条独立的 assistant text 消息（ADR-027 决策 2）
///
/// - `summary` 经 `OutputTruncator` 截断（对齐工具输出截断策略，ADR-027 负面后果第 3 条），
///   截断产物文本与后续 TEXT_MESSAGE 事件载荷同源
/// - 坐标为 finish 轮坐标 `(batch, turn)`，与 finish 轮 assistant(tool_use) / tool_result 同坐标
/// - 不在此发事件（事件发布归步骤 2），只构造并返回消息
fn materialize_finish_summary(
    &self,
    summary: &str,
    batch: usize,
    turn: usize,
) -> anyhow::Result<Message> {
    // 1. 截断：self.output_truncator.truncate(工具名, summary, &session.workspace)
    // 2. Message::assistant_text(截断后文本).with_coord(batch as i32, turn as i32)
    { ... }
}
```

> 说明：`materialize_finish_summary` 与 `emit_text_message`（步骤 2）协作完成「物化消息 + 事件」闭环；
> 步骤 1 先落消息，步骤 2 在 `return` 前补发事件。二者最终可合并到同一终止块，但按步骤拆分保持可独立验证。

---

## 调用关系

```
run_inner（终止工具块）
   │
   ├─ materialize_finish_summary(summary, batch, turn)   ← 截断 + 构造 assistant text 消息
   │        └─ self.output_truncator.truncate(...)       ← 复用既有截断器（50KB 阈值 + 占位符）
   │
   ├─ delta_messages.push(物化消息)                       ← 追加到本轮待持久化集合
   ├─ session.append(物化消息)                            ← 追加到内存历史（resume/回放用）
   │
   └─ self.persist_step(session, delta_messages, delta_execs, "running", None)
            └─ ConversationContext::checkpoint()          ← 唯一写入口，单事务：
                                                             assistant(tool_use) + tool_result + 物化 assistant(text)
```

---

## 设计要点

1. **补 checkpoint 而非另设写入口**：终止块当前直接 `return`，是「checkpoint 唯一写入口」红线下的唯一漏网路径。补 `persist_step`（其内部仍走 `checkpoint()`），不改动 `store.rs`，符合 `coding-rule.md` §10.1「运行时主路径不得散落 save_msg」。

2. **物化消息与 finish 轮同坐标 `(batch, turn)`**：`turn` 语义为「batch 内相对 REASON 轮次」，物化 summary 不产生新 REASON，应归属本轮而非虚构 `turn+1` 坐标——否则 `load_recent_messages` 会出现「无 REASON 的孤立坐标」，破坏窗口选择与 resume 恢复。同坐标下消息顺序 = checkpoint 插入顺序（assistant → tool_result → 物化 text），配对正确。

3. **`status = "running"` 而非 `"completed"`**：与 EndTurn 路径（L826）完全一致——StepEnd checkpoint 先落 `running`，`run_core` 末尾的「最终状态落盘」再据 `Completed` 落 `completed`。避免在终止块提前落终态导致 run_core 末尾重复/不一致。

4. **物化用 `Message::assistant_text`（复用 shared 既有构造器）**：不新增消息类型、不改 `ContentBlock`（复用优先决策树第 2 分支——shared 已有且完全满足）。物化消息 role = assistant、content = `[Text{text}]`，与 EndTurn 路径 assistant 消息同构，前端回放与 resume 无感知路径差异。

5. **summary 经 `OutputTruncator` 截断**：ADR-027 负面后果第 3 条「模型若把超长内容塞 summary」的缓解——复用既有 `OutputTruncator::truncate`（`agent/context/truncator.rs`，同层复用合法），50KB 阈值 + 占位符 + 完整内容落 workspace cache，不新造截断逻辑。物化消息文本与事件载荷取同一份截断文本，保证「事件/库同源」。

6. **空 summary 跳过物化但不跳落库**：`text.is_empty()` 时只 `persist_step`（finish 轮 assistant + tool_result 仍全量落库，修复持久化缺口），不 push 物化消息、不发事件（对齐「空响应防御不产生空消息」原则，ADR-027 决策 4）。

7. **`Completed { text }` 携带原文**：`text` 保持从 `tool_results` 提取的原文（worker 侧仅日志，不影响前端），物化消息/事件载荷用截断文本。前端最终文本以 TEXT_MESSAGE 事件与 DB 物化消息为准（截断后）。
