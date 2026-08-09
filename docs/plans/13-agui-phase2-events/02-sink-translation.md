# 步骤 02：stream_sink.rs 翻译层

> 文件：`src/agent/provider/stream_sink.rs`
> 依赖：[步骤 01](./01-wire-types.md)（wire 类型 + 内部事件变体）

---

## 目标

在 `RunState::on_event` 中新增 5 个翻译分支，将 Phase 2 内部事件映射为 AG-UI wire 事件。

---

## 模块结构

```
src/agent/provider/
└── stream_sink.rs  ← RunState::on_event 新增 5 个 match 分支
```

---

## 核心定义

### on_event 新增分支（伪代码）

```rust
impl RunState {
    pub(crate) fn on_event(
        &mut self,
        meta: &EnvelopeMeta,
        event: &AgentStreamEvent,
    ) -> Vec<AguiEnvelope> {
        // ... 已有 match 分支保持不变 ...

        match event {
            // ── P2-01: Suspended → RUN_FINISHED { outcome: Interrupt } ──
            AgentStreamEvent::Suspended { suspended_calls } => {
                // 1. 将 SuspendedCallData 映射为 AguiInterrupt
                let interrupts: Vec<AguiInterrupt> = suspended_calls
                    .iter()
                    .map(|c| AguiInterrupt {
                        id: c.tool_use_id.clone(),
                        reason: "tool_call".into(),  // 固定值（Phase 2 不区分 reason）
                        message: Some(format!("工具「{}」等待审批", c.tool_name)),
                        tool_call_id: Some(c.tool_use_id.clone()),
                        response_schema: None,
                        expires_at: None,
                    })
                    .collect();

                // 2. 发 RUN_FINISHED { outcome: Interrupt }，清空 run_id（终态）
                let finished_run_id = std::mem::take(&mut self.run_id);
                vec![wrap(AguiEvent::RunFinished {
                    thread_id,
                    run_id: finished_run_id,
                    outcome: AguiOutcome::Interrupt { interrupts },
                    stop_reason: Some("interrupt".into()),
                })]
            }

            // ── P2-02: ToolResult → TOOL_CALL_RESULT ──
            AgentStreamEvent::ToolResult { tool_call_id, content, is_error: _ } => {
                // is_error 不映射到标准字段（官方 schema 无 isError），前端通过 content 判断
                vec![wrap(AguiEvent::ToolCallResult {
                    message_id: tool_call_id.clone(),  // 复用 toolCallId
                    tool_call_id: tool_call_id.clone(),
                    content: content.clone(),
                    role: Some("tool".into()),
                })]
            }

            // ── P2-04: MessagesSnapshot → MESSAGES_SNAPSHOT ──
            AgentStreamEvent::MessagesSnapshot { messages } => {
                vec![wrap(AguiEvent::MessagesSnapshot {
                    messages: messages.clone(),
                })]
            }

            // ── P2-03: StateSnapshot → STATE_SNAPSHOT ──
            AgentStreamEvent::StateSnapshot { snapshot } => {
                vec![wrap(AguiEvent::StateSnapshot {
                    snapshot: snapshot.clone(),
                })]
            }

            // ── P2-03: StateDelta → STATE_DELTA ──
            AgentStreamEvent::StateDelta { delta } => {
                vec![wrap(AguiEvent::StateDelta {
                    delta: delta.clone(),
                })]
            }
        }
    }
}
```

---

## 调用关系

```
LoopEngine::run() / dispatch_tools() / SSE handler
    │
    │  emit(AgentStreamEvent::Suspended / ToolResult / ...)
    │
    ▼
RedisStreamSink::emit()
    │
    │  publish_translated() → RunState::on_event()
    │
    ▼
AG-UI wire 事件 JSON → redis PUBLISH → SSE data 行
```

---

## 设计要点

1. **Suspended 分支必须清空 run_id**：与 StreamEnd(非 tool_use) 相同的清空逻辑——`RUN_FINISHED` 是终态事件，发送后 run 结束。SSE bridge 的 `is_terminal()` 检测到 `RUN_FINISHED` 后关闭流。

2. **ToolResult 不走 delta 缓冲**：`ToolResult` 不是增量事件（一次性完整送达），在 `RedisStreamSink::emit` 中属于"非 delta 事件"，会 flush 残留缓冲后直通发布。已有逻辑天然兼容，无需特殊处理。

3. **MessagesSnapshot / StateSnapshot / StateDelta 均为一次性事件**：不走 delta 缓冲，直通发布。

4. **`is_error` 不映射到 AG-UI 标准字段**：官方 `TOOL_CALL_RESULT` schema 无 `isError` 字段。错误信息通过 `content` 文本表达（如 `"Error: ..."` 前缀），或通过 AG-UI passthrough 扩展字段 `isError` 传递。本期采用 content 表达（最小改动），扩展字段留后续优化。
