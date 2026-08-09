# 步骤 04：TOOL_CALL_RESULT（工具执行结果推送）

> 文件：`src/agent/loop_engine.rs`
> 依赖：[步骤 01](./01-wire-types.md)、[步骤 02](./02-sink-translation.md)
> 可与 [步骤 03](./03-interrupt-integration.md) / [步骤 05](./05-messages-snapshot.md) 并行

---

## 目标

在 LoopEngine `dispatch_tools()` 返回后、结果注入上下文（FEEDBACK 阶段）前，经 sink 发布每个工具执行结果，使前端能展示工具输出。

---

## 模块结构

```
src/agent/
└── loop_engine.rs  ← run_inner() FEEDBACK 阶段新增 emit 循环
```

---

## 核心定义

### run_inner() FEEDBACK 阶段新增（伪代码）

当前代码 L775-799，FEEDBACK 阶段遍历 `tool_results` 注入上下文。在此循环中新增 emit：

```rust
// ── FEEDBACK ── 工具结果注入上下文（截断在注入前统一处理，StepEnd 组装期）
for result in &tool_results {
    let tool_name = response.tool_calls.iter()
        .find(|c| c.id == result.tool_use_id)
        .map(|c| c.name.as_str())
        .unwrap_or("tool");

    let truncated = self.output_truncator
        .truncate(tool_name, &result.content, &session.workspace);

    // ── P2-02: 发布 TOOL_CALL_RESULT（截断后文本）──
    let _ = self.event_sink
        .emit(AgentStreamEvent::ToolResult {
            tool_call_id: result.tool_use_id.clone(),
            content: truncated.text.clone(),
            is_error: result.is_error,
        })
        .await;

    // 已有：构造 tool_result 消息注入上下文
    let msg = Message::tool_result_with_content(
        &result.tool_use_id, truncated.text, result.is_error,
    ).with_coord(batch as i32, turn as i32);
    // ...
}
```

### 挂起调用不发布 ToolResult

挂起工具（`result.suspended == true`）不进入 FEEDBACK 循环（当前代码 L754 检测到挂起后提前返回 `Suspended`），因此天然不会发布 ToolResult——符合语义（挂起工具尚未执行，无结果可推）。

---

## 调用关系

```
dispatch_tools() 返回 (Vec<ToolResult>, Vec<ToolExecRecord>)
    │
    ▼
run_inner() FEEDBACK 阶段
    │
    ├── emit(ToolResult { tool_call_id, content, is_error })  ← 新增
    │     │
    │     ▼
    │   sink → TOOL_CALL_RESULT → redis → SSE → 前端展示
    │
    └── Message::tool_result_with_content(...) → session.append()  ← 已有
```

---

## 设计要点

1. **发布截断后文本**：工具输出可能很大（如 run_script 输出几万字符），截断后的文本才是实际注入上下文的内容，前端展示的也应与之一致。`OutputTruncator` 已处理截断 + `...(truncated)` 标记 + 落盘完整内容。

2. **emit 失败不中断 loop**：与所有 sink emit 一致，`let _ =` 忽略错误，仅 warn（由 `publish_translated` 内部处理）。

3. **`is_error` 不映射到 AG-UI 标准字段**：官方 `TOOL_CALL_RESULT` schema 无 `isError`。前端通过 `content` 内容判断（错误内容通常以 `"Error:"` 或 `"错误:"` 开头）。后续可通过 passthrough 扩展字段 `isError` 补充。

4. **不影响 consume_and_replay 路径**：resume 恢复时的 replay 路径（L491-546）也注入 tool_result 消息，但该路径不需要发布 ToolResult（前端在首次 run 的 SSE 中已收到结果，resume 是新 run）。
