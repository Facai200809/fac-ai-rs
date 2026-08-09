# 步骤 01：AG-UI wire 类型 + 内部事件变体定义

> 文件：`src/shared/schema/agui.rs`、`src/shared/schema/stream.rs`
> 依赖：无（基础类型层）

---

## 目标

为 Phase 2 的 4 项能力补全所有 DTO 类型定义，使后续翻译层和集成层有类型可用。

---

## 模块结构

```
src/shared/schema/
├── agui.rs    ← 扩展 AguiOutcome + 新增 AguiInterrupt + 扩展 AguiEvent
└── stream.rs  ← 扩展 AgentStreamEvent（新增 5 个变体）
```

---

## 核心定义

### 1. agui.rs — AguiOutcome 扩展

```rust
/// RUN_FINISHED 的结果类型（官方 outcome 判别）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AguiOutcome {
    /// 正常完成
    Success,
    /// 中断——等待用户决策（AG-UI §4.3 Interrupt）
    Interrupt {
        /// 中断描述列表（一个 run 可含多个并行中断）
        interrupts: Vec<AguiInterrupt>,
    },
}
```

### 2. agui.rs — AguiInterrupt 新增

```rust
/// AG-UI 中断描述（对应官方 Interrupt schema）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AguiInterrupt {
    /// 关联键（MAS 内部 = tool_use_id）
    pub id: String,
    /// 中断原因："tool_call" | "input_required" | "confirmation"
    pub reason: String,
    /// 人类可读提示（前端兜底展示）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 绑定的工具调用 ID（关联之前的 TOOL_CALL_* 序列）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// 期望 resume.payload 的 JSON Schema（可选，本期不消费）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_schema: Option<serde_json::Value>,
    /// TTL（ISO-8601，过期 resume 触发 RUN_ERROR；可选）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}
```

### 3. agui.rs — AguiEvent 扩展（3 个新变体）

```rust
pub enum AguiEvent {
    // ... 已有变体保持不变 ...

    /// 工具执行结果（P2-02）
    ToolCallResult {
        /// 消息 ID（复用 toolCallId）
        message_id: String,
        /// 工具调用 ID（关联之前的 TOOL_CALL_* 序列）
        tool_call_id: String,
        /// 执行结果（一次性完整送达）
        content: String,
        /// 角色（固定 "tool"）
        #[serde(skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },

    /// 消息历史快照（P2-04）
    MessagesSnapshot {
        /// 完整对话历史
        messages: Vec<serde_json::Value>,
    },

    /// 状态快照（P2-03）
    StateSnapshot {
        /// 完整状态
        snapshot: serde_json::Value,
    },

    /// 状态增量（P2-03）
    StateDelta {
        /// RFC 6902 JSON Patch 操作列表
        delta: Vec<serde_json::Value>,
    },
}
```

### 4. stream.rs — SuspendedCallData 新增（shared 层 DTO）

```rust
/// 挂起工具调用的传输 DTO（shared 层，不依赖 agent 层）
///
/// 与 `agent::session::SuspendedCall` 字段一一对应，
/// LoopEngine 在 emit 前做值拷贝转换（`SuspendedCall.into()`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SuspendedCallData {
    /// 对应 LLM 分配的调用 ID
    pub tool_use_id: String,
    /// 工具名称
    pub tool_name: String,
    /// 调用参数
    pub args: serde_json::Value,
}
```

### 5. stream.rs — AgentStreamEvent 扩展（5 个新变体）

```rust
pub enum AgentStreamEvent {
    // ... 已有变体保持不变 ...

    /// run 挂起（等待外部决策）—— Interrupt/Resume 人机协同（P2-01）
    Suspended {
        /// 挂起的工具调用清单（shared 层 DTO，由 agent 层 SuspendedCall 转换）
        suspended_calls: Vec<SuspendedCallData>,
    },

    /// 工具执行结果（P2-02）
    ToolResult {
        /// 工具调用 ID
        tool_call_id: String,
        /// 执行结果文本
        content: String,
        /// 是否为错误
        is_error: bool,
    },

    /// 消息历史快照（P2-04）
    MessagesSnapshot {
        /// 完整对话历史（序列化后的 Message JSON 数组）
        messages: Vec<serde_json::Value>,
    },

    /// 状态快照（P2-03）
    StateSnapshot {
        /// 完整状态
        snapshot: serde_json::Value,
    },

    /// 状态增量（P2-03）
    StateDelta {
        /// RFC 6902 JSON Patch 操作列表
        delta: Vec<serde_json::Value>,
    },
}
```

---

## 调用关系

```
AgentStreamEvent (stream.rs)     AguiEvent / AguiOutcome / AguiInterrupt (agui.rs)
        │                                       │
        └─────────── stream_sink.rs ────────────┘
                    （步骤 02 翻译层）
```

---

## 设计要点

1. **`AgentStreamEvent::Suspended` 使用 shared 层 DTO**：`SuspendedCall` 定义在 `agent/session.rs`（应用层），但 `stream.rs` 在 `shared/schema/`（叶子模块），**MUST NOT** 引用 `agent` 层类型（ARCHITECTURE.md §3.2 红线第 1 条）。解决方案：在 `stream.rs` 中定义 `SuspendedCallData`（仅含 `tool_use_id` / `tool_name` / `args`），LoopEngine 在 emit 前做 `SuspendedCall → SuspendedCallData` 的 `From` trait 值拷贝转换。

2. **`AguiOutcome` tagged enum**：已有的 `#[serde(tag = "type", rename_all = "snake_case")]` 天然支持 `{ "type": "success" }` 和 `{ "type": "interrupt", "interrupts": [...] }` 判别，无需改序列化方式。

3. **`MessagesSnapshot.messages` 用 `Vec<serde_json::Value>`**：避免在 shared 层定义完整的 AG-UI Message 类型（当前无需求），消息序列化为 JSON 后直接放入。

4. **P2-03 StateSnapshot/StateDelta 类型先定义但暂不实现集成**：状态模型需要单独决策（MAS 的"状态"语义未定），类型预留但步骤 06 前不做 LoopEngine 集成。
