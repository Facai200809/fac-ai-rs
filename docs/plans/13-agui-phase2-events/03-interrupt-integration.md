# 步骤 03：Interrupt 集成（LoopEngine 挂起→Suspended 事件）

> 文件：`src/agent/loop_engine.rs`、`src/gateway/service/sse.rs`
> 依赖：[步骤 01](./01-wire-types.md)、[步骤 02](./02-sink-translation.md)
> 可与 [步骤 04](./04-tool-result.md) / [步骤 05](./05-messages-snapshot.md) 并行

---

## 目标

修改 LoopEngine `run()` 方法的补发终态事件逻辑：当 outcome 为 `Suspended` 时，发 `AgentStreamEvent::Suspended` 而非 `StreamEnd { stop_reason: "end_turn" }`，使 sink 翻译出 `RUN_FINISHED { outcome: Interrupt }`。

---

## 模块结构

```
src/agent/
└── loop_engine.rs  ← run() L295-302 补发逻辑改为 match 分支

src/gateway/service/
└── sse.rs          ← is_terminal() 验证兼容（无需改动，RUN_FINISHED 已检测）
```

---

## 核心定义

### 1. loop_engine.rs — run() 补发终态事件逻辑修改

**改前**（当前代码 L295-302）：

```rust
// 所有非 Failed 路径统一补发 StreamEnd
if !matches!(outcome, LoopOutcome::Failed { .. }) {
    let _ = self.event_sink
        .emit(AgentStreamEvent::StreamEnd { stop_reason: "end_turn".into() })
        .await;
}
```

**改后**：

```rust
match &outcome {
    // Failed：StreamError 已在 run_inner 内发送，跳过
    LoopOutcome::Failed { .. } => {}

    // Suspended：发 Suspended 事件（sink 翻译为 RUN_FINISHED { outcome: Interrupt }）
    LoopOutcome::Suspended { suspended_calls, .. } => {
        // SuspendedCall(agent 层) → SuspendedCallData(shared 层) 值拷贝转换
        let calls: Vec<SuspendedCallData> = suspended_calls
            .iter().map(|c| c.clone().into()).collect();
        let _ = self.event_sink
            .emit(AgentStreamEvent::Suspended {
                suspended_calls: calls,
            })
            .await;
    }

    // 正常结束 / 预算耗尽：补发 StreamEnd（sink 翻译为 RUN_FINISHED { outcome: Success }）
    _ => {
        let _ = self.event_sink
            .emit(AgentStreamEvent::StreamEnd { stop_reason: "end_turn".into() })
            .await;
    }
}
```

### 2. sse.rs — is_terminal() 验证

当前 `is_terminal` 实现：

```rust
pub(crate) fn is_terminal(payload: &str) -> bool {
    payload.contains("\"RUN_FINISHED\"") || payload.contains("\"RUN_ERROR\"")
}
```

**无需改动**：`RUN_FINISHED { outcome: { type: "interrupt" } }` 的 JSON 仍包含 `"RUN_FINISHED"` 字符串，`is_terminal` 天然兼容。

---

## 调用关系

```
run_inner() 返回 LoopOutcome::Suspended { suspended_calls }
    │
    ▼
run() match outcome 分支
    │
    │  emit(AgentStreamEvent::Suspended { suspended_calls })
    │
    ▼
RedisStreamSink::emit() → publish_translated()
    │
    │  RunState::on_event() → Suspended 分支
    │
    ▼
RUN_FINISHED { outcome: { type: "interrupt", interrupts: [...] } }
    │
    ▼
redis PUBLISH → SSE data 行
    │
    ▼
is_terminal() 检测到 "RUN_FINISHED" → SSE 流关闭
    │
    ▼
前端收到 interrupt outcome → 展示审批 UI
```

---

## 设计要点

1. **RESUME 流程无需改动**：`LoopEngine.resume()` → `run("")` → checkpoint 恢复 → consume_and_replay() → 继续推理，这条链路已完全实现。resume 请求经 Gateway → PG queue → Worker → `parse_resume_payload()` → `ResumeDecision[]` → `LoopEngine.resume()`，与 Phase 1 HITL 机制一致。

2. **`Suspended` 事件不经过 `StreamEnd` 的 run_id 抑制逻辑**：`Suspended` 是独立事件变体，不会触发 `StreamEnd` 分支。sink 的 `on_event` 在 Suspended 分支中主动清空 run_id，确保下一次 run 的 StreamStart 能正确发 `RUN_STARTED`。

3. **`SuspendedCall → SuspendedCallData` 转换**：`SuspendedCall` 定义在 `agent/session.rs`（应用层），不能直接放入 `AgentStreamEvent`（shared 层）。LoopEngine emit 前通过 `From` trait 做 `SuspendedCall.into()` 值拷贝为 `SuspendedCallData`（shared 层 DTO，步骤 01 定义）。仅含 `String` / `serde_json::Value`，转换成本极低。

4. **LoopOutcome::Suspended 的 checkpoint 已在 run_inner 内完成**：run_inner L754-772 已将 `status = "waiting"` + `state = { suspended_calls }` 持久化。run() 末尾的 `!matches!(outcome, LoopOutcome::Suspended { .. })` 跳过逻辑已存在，无需改动。
