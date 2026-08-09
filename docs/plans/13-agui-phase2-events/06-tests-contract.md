# 步骤 06：测试 + 契约同步 + 验收

> 文件：`src/test/unit/agui_sink.rs`、`src/test/unit/repl_stream.rs`、`spec/agent-contract.md`
> 依赖：[步骤 01-05](./README.md) 全部前置步骤

---

## 目标

补全单元测试、更新行为契约、验证全部 Phase 2 能力端到端可用。

---

## 模块结构

```
src/test/unit/
├── agui_sink.rs     ← 新增 Interrupt / ToolResult / MessagesSnapshot 翻译测试
└── repl_stream.rs   ← 新增事件渲染测试

spec/
└── agent-contract.md ← §6 更新映射表 + Phase 2 标注
```

---

## 核心定义

### 1. agui_sink.rs 新增测试用例

```rust
// ── Interrupt 翻译 ──

#[test]
fn 挂起事件_翻译为_run_finished_interrupt() {
    // 输入：AgentStreamEvent::Suspended { suspended_calls }
    // 断言：AguiEvent::RunFinished { outcome: Interrupt { interrupts } }
    // 断言：run_id 已清空（终态）
}

#[test]
fn interrupt_的_id_等于_tool_use_id() {
    // 断言：AguiInterrupt.id == SuspendedCall.tool_use_id
}

#[test]
fn interrupt_的_reason_固定为_tool_call() {
    // 断言：AguiInterrupt.reason == "tool_call"
}

#[test]
fn interrupt_后_run_id_清空_确保下次_run_started() {
    // 发 Suspended → 检查 run_id 空
    // 再发 StreamStart → 检查 RUN_STARTED 发出（新 run_id）
}

// ── ToolResult 翻译 ──

#[test]
fn 工具结果_翻译为_tool_call_result() {
    // 输入：AgentStreamEvent::ToolResult { tool_call_id, content, is_error }
    // 断言：AguiEvent::ToolCallResult { messageId == toolCallId, content }
}

// ── MessagesSnapshot 翻译 ──

#[test]
fn 消息快照_翻译为_messages_snapshot() {
    // 输入：AgentStreamEvent::MessagesSnapshot { messages: [...] }
    // 断言：AguiEvent::MessagesSnapshot { messages 原样 }
}

// ── StateSnapshot / StateDelta 翻译 ──

#[test]
fn 状态快照_翻译为_state_snapshot() { /* ... */ }

#[test]
fn 状态增量_翻译为_state_delta() { /* ... */ }
```

### 2. repl_stream.rs 新增渲染分支 + 测试

当前 `render_stream_event` 对非文本事件（如 `RunFinished`）返回空串（静默处理）。
Phase 2 需新增两个渲染分支：

```rust
// render_stream_event 新增分支：

// RunFinished { outcome: Interrupt } → 返回中断提示文本
// RunFinished { outcome: Success } → 保持静默（已有行为）
AguiEvent::RunFinished { outcome, .. } => match outcome {
    AguiOutcome::Interrupt { interrupts } => {
        // 渲染中断提示，如 "⏸ 工具「xxx」等待审批...\n"
    }
    AguiOutcome::Success => String::new(),  // 静默
},

// ToolCallResult → 渲染工具输出摘要
AguiEvent::ToolCallResult { tool_call_id, content, .. } => {
    // 渲染如 "  → {content前100字符}\n"
},

// 对应测试用例：

#[test]
fn interrupt_outcome_展示等待提示() {
    // 构造 RunFinished { outcome: Interrupt { interrupts: [...] } }
    // 断言 render_stream_event 输出含中断提示文本
}

#[test]
fn tool_call_result_展示工具输出() {
    // 构造 ToolCallResult { content: "执行成功" }
    // 断言 render_stream_event 输出含 "执行成功"
}
```

### 3. spec/agent-contract.md 更新

§6 映射表已在步骤 03 中更新（Phase 2 待实现行）。本步骤将状态标注从"待实现"改为"已实现"：

```
| **（Phase 2 已实现）** Suspended { suspended_calls } | RUN_FINISHED { outcome: Interrupt } | ... |
| **（Phase 2 已实现）** ToolResult { ... } | TOOL_CALL_RESULT { ... } | ... |
| **（Phase 2 已实现）** MessagesSnapshot { ... } | MESSAGES_SNAPSHOT { ... } | ... |
```

---

## 验收方式

### 单元测试

```bash
cargo test -- --test-threads=1
```

全量测试通过，重点验证新增测试用例：
- `挂起事件_翻译为_run_finished_interrupt`
- `工具结果_翻译为_tool_call_result`
- `消息快照_翻译为_messages_snapshot`

### 集成验证（CLI）

```bash
# 1. Interrupt 场景验证
mas agent run "请帮我搜索 XXX" --conversation-id {N}
# 预期：agent 调用 ask_user 或 Hook Suspend → 挂起
# SSE 输出：RUN_FINISHED { outcome: { type: "interrupt" } }
# CLI 提示：挂起，使用 mas agent resume 恢复

# 2. Resume 场景验证
mas agent resume --conversation-id {N} --tool-use-id {ID} --action resume --value "用户回复"
# 预期：恢复 run，继续推理

# 3. ToolResult 场景验证
mas agent run "帮我读取 data.json" --conversation-id {N}
# 预期：TOOL_CALL_START → ARGS → END → TOOL_CALL_RESULT（工具结果推送到前端）

# 4. MessagesSnapshot 场景验证
# 首次 POST /chat → SSE 流首条事件为 MESSAGES_SNAPSHOT（含历史消息）
```

### 编译验证

```bash
./selfcheck.sh
```

确保：
- 依赖方向无越界（`grep` 自检通过）
- 契约同步检查通过
- 编译无 warning

---

## 设计要点

1. **测试覆盖翻译层而非集成层**：`RunState::on_event` 是纯函数（输入事件 → 输出 wire 事件列表），测试不依赖 redis / DB，执行快速可靠。

2. **契约更新时机**：在代码实现完成后、selfcheck 前。selfcheck 的契约同步检查会验证 `agent-contract.md` 与代码一致。

3. **P2-03 STATE_SNAPSHOT/DELTA 的测试**：类型定义和翻译层测试在步骤 06 完成，但 LoopEngine 集成留待状态模型决策后再做（总纲 §五设计决策待确认）。
