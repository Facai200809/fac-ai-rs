# 步骤 4：挂起状态模型（HITL 基础）

> 文件：`src/agent/session.rs` + `src/agent/tool/trait.rs` + `src/agent/tool/builtin/control.rs` + `src/agent/loop_engine.rs`
> 依赖：[步骤 1](./01-run-snapshot-model.md)
> 对应契约：`agent-contract.md` §1（`Suspended`）、§3（挂起信号）、§5（Run 状态与挂起）

---

## 目标

- `Session` 增加 `run_status`（Running / Waiting / Done）与 `suspended_calls`。
- `ToolResult` 增加 `suspended` 字段与 `suspend()` 构造器。
- `ask_user` 从终止工具改为挂起工具；`LoopOutcome` 增加 `Suspended`。
- 挂起调用列表随 checkpoint 写入 `agent_run_snapshots.state`。

## 模块结构

```
src/agent/
├── session.rs                    ← [改] RunStatus + SuspendedCall + run_status/suspended_calls
├── tool/trait.rs                 ← [改] ToolResult +suspended + suspend()
├── tool/builtin/control.rs       ← [改] ask_user 挂起化（is_terminal=false）
├── loop_engine.rs                ← [改] LoopOutcome::Suspended + 挂起检测 + state 写入
└── shared/schema/chat.rs         ← [改] ToolResult 序列化兼容（#[serde(default)]）
```

## 核心定义

```rust
// ── session.rs ──
pub enum RunStatus { Running, Waiting, Done }

pub struct SuspendedCall {
    pub tool_use_id: String,
    pub tool_name: String,
    pub args: serde_json::Value,
}

pub struct Session {
    // ...现有字段...
    pub run_status: RunStatus,
    pub suspended_calls: Vec<SuspendedCall>,
}

// ── tool/trait.rs ──
pub struct ToolResult {
    pub tool_use_id: String,
    pub content: String,
    pub is_error: bool,
    pub suspended: bool,        // #[serde(default)] 保证 wire 兼容
}

impl ToolResult {
    pub fn suspend(tool_use_id: impl Into<String>, reason: impl Into<String>) -> Self {
        Self { tool_use_id: tool_use_id.into(), content: reason.into(), is_error: false, suspended: true }
    }
}

// ── control.rs ──
impl Tool for AskUserTool {
    fn is_terminal(&self) -> bool { false }          // 不再终止
    async fn call(&self, args, ctx) -> ToolResult {
        ToolResult::suspend(tool_use_id, 提问文本)     // 挂起而非返回文本
    }
}

// ── loop_engine.rs ──
pub enum LoopOutcome {
    Completed { text: String },
    BudgetExhausted { turns: usize, cost_usd: f64, partial: Option<String> },
    Suspended { text: String, suspended_calls: Vec<SuspendedCall> },
}
```

## 调用关系

```
ask_user 工具 ──▶ ToolResult::suspend ──▶ LoopEngine 检测 suspended==true
      │                                      │
      │                                      ├─ 提取提问文本为 text
      │                                      ├─ session.run_status = Waiting
      │                                      ├─ session.suspended_calls 记录清单
      │                                      └─ checkpoint state = {"suspended_calls": [...]}
      ▼
返回 LoopOutcome::Suspended → CLI 输出挂起清单 + 提示 `mas agent resume`
```

## 设计要点

1. **`ask_user` 语义变化是有意的**（`agent-contract.md` §1 注释已声明）：一次性"问完即完"→ 可恢复挂起。`finish` 不受影响。
2. **`suspended` 不新增 ContentBlock 变体**：仅运行时信号，`#[serde(default)]` 保证旧消息反序列化兼容（`database-contract.md` 消息 content 不变）。
3. **挂起不注入 tool_result**：挂起的工具调用结果**不得**作为 tool_result 消息回传 LLM（否则 LLM 会误以为问题已解决），而是记录 `suspended_calls` 待决策（`coding-rule.md` §10.2）。
4. **纯内存模式降级**：`store = None` 时挂起无持久化承载 → `ask_user` 降级为直接返回文本（与现状一致，`agent-contract.md` §3 允许）。
