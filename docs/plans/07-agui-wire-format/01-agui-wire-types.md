# 步骤 1：AG-UI wire 类型定义

> 文件：`src/shared/schema/agui.rs`、`src/shared/schema/mod.rs`、`src/test/unit/agui_schema.rs`
> 依赖：无（基础类型，其他步骤的地基）

---

## 目标

定义 AG-UI 协议 wire 事件类型（`AguiEvent` 事件枚举 + `AguiEnvelope` 信封 + `AguiOutcome` 结果枚举），
作为 redis 通道上的新载荷格式，并提供序列化单测验证 JSON 形状与官方协议一致。

---

## 模块结构

```
src/shared/schema/
├── mod.rs          ← 修改：登记 pub mod agui;
└── agui.rs         ← 新增：AG-UI wire 事件类型（纯 DTO，无 IO）

src/test/unit/
├── mod.rs          ← 修改：登记 pub mod agui_schema;
└── agui_schema.rs  ← 新增：序列化 / 反序列化单测
```

---

## 核心定义

```rust
//! AG-UI 协议 wire 事件类型定义。
//!
//! 定义 redis 通道上的 AG-UI 事件载荷（官方协议格式，字段 camelCase）：
//! - [`AguiEvent`]：事件枚举（tagged `type`，SCREAMING_SNAKE_CASE）
//! - [`AguiOutcome`]：RUN_FINISHED 的结果枚举（本期仅 success）
//! - [`AguiEnvelope`]：事件信封（flatten 事件 + AG-UI passthrough 扩展字段）
//!
//! 本模块是纯 DTO（叶子），不引用 `stream.rs` 等任何同层模块；
//! 内部事件 → AG-UI 的翻译逻辑在 `src/agent/provider/stream_sink.rs`。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// AG-UI 事件类型——redis 通道载荷（一条 PUBLISH = 一个事件 JSON）
///
/// 字段命名遵循官方 schema（camelCase），Rust 侧 snake_case 经 serde 映射。
/// 事件 type 为官方 SCREAMING_SNAKE_CASE 值。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AguiEvent {
    /// 一轮推理开始（StreamStart → RUN_STARTED）
    RunStarted {
        thread_id: String,
        run_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent_run_id: Option<String>,
    },

    /// 文本输出开始（TextStart → TEXT_MESSAGE_START；role 恒为 "assistant"）
    TextMessageStart {
        message_id: String,
        role: String,
    },

    /// 文本增量块（TextDelta → TEXT_MESSAGE_CONTENT；delta 非空）
    TextMessageContent {
        message_id: String,
        delta: String,
    },

    /// 文本输出结束（TextEnd → TEXT_MESSAGE_END；whole 协议无此字段，丢弃）
    TextMessageEnd {
        message_id: String,
    },

    /// 推理输出开始（ReasonStart → REASONING_MESSAGE_START；role 恒为 "reasoning"）
    ReasoningMessageStart {
        message_id: String,
        role: String,
    },

    /// 推理增量块（ReasonDelta → REASONING_MESSAGE_CONTENT）
    ReasoningMessageContent {
        message_id: String,
        delta: String,
    },

    /// 推理输出结束（ReasonEnd → REASONING_MESSAGE_END）
    ReasoningMessageEnd {
        message_id: String,
    },

    /// 工具调用开始（ToolStart → TOOL_CALL_START；toolCallId = 内部 message_id）
    ToolCallStart {
        tool_call_id: String,
        tool_call_name: String,
    },

    /// 工具参数增量块（ToolDelta → TOOL_CALL_ARGS；JSON 片段原样转发）
    ToolCallArgs {
        tool_call_id: String,
        delta: String,
    },

    /// 工具调用结束（ToolEnd → TOOL_CALL_END）
    ToolCallEnd {
        tool_call_id: String,
    },

    /// 一轮推理正常结束（StreamEnd → RUN_FINISHED；stopReason 为扩展字段）
    RunFinished {
        thread_id: String,
        run_id: String,
        outcome: AguiOutcome,
        #[serde(skip_serializing_if = "Option::is_none")]
        stop_reason: Option<String>,
    },

    /// 一轮推理失败（StreamError → RUN_ERROR）
    ///
    /// 官方 schema 仅 { message, code? }，无 threadId/runId；
    /// 如需可在 AguiEnvelope 扩展字段补充。
    RunError {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
}

/// RUN_FINISHED 的结果类型（官方 outcome 判别）
///
/// 本期仅 success；interrupt 为 Phase 2（Interrupt 审批）预留。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AguiOutcome {
    /// 正常完成
    Success,
}

/// AG-UI 事件信封——事件 + 扩展字段（AG-UI `passthrough` 宽松兼容）
///
/// 序列化后为扁平 JSON（`#[serde(flatten)]`），type 字段在顶层：
/// ```json
/// { "type": "TEXT_MESSAGE_CONTENT", "messageId": "3fa8...", "delta": "你好",
///   "sequence": 2, "sessionId": "uuid-xxx", "turn": 0 }
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AguiEnvelope {
    /// AG-UI 事件（flatten 到顶层）
    #[serde(flatten)]
    pub event: AguiEvent,

    /// 事件序号（原 envelope 的全局递增序号，redis 乱序时兜底排序键）
    pub sequence: u64,

    /// 运行时 session ID（原 envelope 保留，排障用）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,

    /// 当前推理轮次（batch 内相对，ADR-006 坐标保留）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<usize>,
}
```

---

## 调用关系

```
src/agent/provider/stream_sink.rs (步骤 2)
        │ 构造 AguiEnvelope { event, sequence, session_id, turn }
        ▼
src/shared/schema/agui.rs
        │ serde_json::to_string / from_str
        ▼
redis PUBLISH / CLI 反序列化（步骤 3）
```

纯 DTO 模块，无内部调用；被 agent（生产）与 cli（消费）双向引用。

---

## 设计要点

1. **为什么放 `shared/schema/agui.rs` 而非 agent 层**：wire 格式是 agent 生产端与消费端（CLI / 未来 gateway）的共享契约，跨层共享的领域类型放 `shared/schema/`（`coding-rule.md` §5），与 `stream.rs` 的 `AgentStreamEvent` 同层同位。
2. **为什么 `agui.rs` 不得引用 `stream.rs`**：`shared/schema` 是叶子模块，同层互不依赖是红线（`ARCHITECTURE.md` §3.2）；翻译逻辑（需要同时看到两个类型）只能放在 agent 层 `stream_sink.rs`。
3. **事件枚举用 `#[serde(tag = "type")]` + SCREAMING_SNAKE_CASE**：产出与官方协议一致的 `"type": "RUN_STARTED"` 形式，官方 SDK 可直接消费；Rust 字段 snake_case + `camelCase` 映射保持 Rust 惯例。
4. **`AguiEnvelope` 用 flatten 而非每个事件内嵌扩展字段**：与现有 `StreamEventEnvelope` 结构同构（`stream.rs` 已验证该模式），扩展字段（sequence / sessionId / turn）集中在信封上，`skip_serializing_if` 保持载荷精简。
5. **为什么 sequence 非 Option 而 sessionId/turn 是 Option**：sequence 是排序兜底键，每次必须携带（设计文档示例每个载荷均有）；sessionId/turn 为排障坐标，语义上由 sink 提供但允许缺省。
6. **`RunError` 无 threadId/runId**：官方 schema 修正后的结论（核验 2026-08-07），不得补造官方字段；threadId/runId 若确需可走信封扩展字段。
7. **`AguiOutcome` 用 tagged enum**：为 Phase 2 的 `{ type: "interrupt", interrupts }` 预留判别结构，届时新增 variant 即可。

---

## 验收

- `cargo test` 通过，`src/test/unit/agui_schema.rs` 覆盖：
  - 每个事件的 `type` 值正确（`RUN_STARTED` / `TEXT_MESSAGE_CONTENT` / `REASONING_MESSAGE_END` / `TOOL_CALL_ARGS` / `RUN_FINISHED` / `RUN_ERROR` 等）
  - 字段 camelCase 序列化（`messageId` / `toolCallId` / `toolCallName` / `threadId` / `runId` / `parentRunId`）
  - `AguiEnvelope` flatten 生效：type 与扩展字段在同一顶层
  - `skip_serializing_if`：`parent_run_id = None` / `stop_reason = None` / `session_id = None` 时不出现
  - `RUN_FINISHED` 序列化结果为 `{"type":"RUN_FINISHED","threadId":"123","runId":"run_x","outcome":{"type":"success"},"sequence":42}`
  - 反序列化 round-trip：`AguiEnvelope` → JSON → 相等（PartialEq 断言）
  - JSON 示例与设计文档 §3.2 逐字段一致
