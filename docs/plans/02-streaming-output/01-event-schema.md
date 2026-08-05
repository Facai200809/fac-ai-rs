# 步骤 1：流式事件类型定义

> 文件：`src/shared/schema/stream.rs`
> 依赖：无

---

## 目标

定义 agent 流式输出事件的类型体系——`AgentStreamEvent` 枚举（语义事件）和 `StreamEventEnvelope` 结构（事件 + 元信息包装），作为 agent 生产端与 gateway 消费端共享的数据契约。

---

## 模块结构

```
src/shared/schema/
├── mod.rs        ← 登记 pub mod stream;
└── stream.rs     ← AgentStreamEvent + StreamEventEnvelope（本步骤新增）
```

---

## 核心定义

### AgentStreamEvent（语义事件枚举）

采用 start / delta / end 生命周期模式，按内容类型分组。
**每组生命周期共享一个 `message_id`**，用于关联 start → delta(s) → end。

```rust
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Agent 流式输出事件——描述一轮推理过程中 LLM 输出的语义片段
///
/// 采用 start / delta / end 生命周期模式：
/// - 流级别：StreamStart → ... → StreamEnd / StreamError
/// - 文本：TextStart → TextDelta(s) → TextEnd（一个 message_id）
/// - 推理：ReasonStart → ReasonDelta(s) → ReasonEnd（一个 message_id）
/// - 工具：ToolStart → ToolDelta(s) → ToolEnd（每个工具调用一个 message_id）
///
/// # message_id 规则
/// 每组 start/delta/end 共享同一个 message_id，由 Provider 在 Start 时分配：
/// - TextStart / ReasonStart：分配新的 UUID
/// - ToolStart：直接使用 genai 返回的 tool_call_id（天然唯一）
///
/// 前端用 message_id 将 delta 归属到正确的 start，
/// 即使丢包或并发也能准确定位生命周期归属。
///
/// 注意：此枚举只含语义信息，传输元信息（conversation_id / turn / sequence 等）
/// 由 [`StreamEventEnvelope`] 包装补充。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentStreamEvent {
    // ── 流级别事件（无 message_id，一轮推理只有一组）──

    /// 流开始（一轮推理开始）
    StreamStart,

    /// 流正常结束（一轮推理完成）
    StreamEnd {
        /// 停止原因（end_turn / tool_use / max_tokens）
        stop_reason: String,
    },

    /// 流错误中断
    StreamError {
        /// 错误描述
        error: String,
    },

    // ── 文本内容生命周期（通用内容流载体）──

    /// 文本输出开始
    ///
    /// `meta` 为可选信封头，用于后续扩展（如 data 产物流）：
    /// - 普通 LLM 文本输出：`meta = None`
    /// - 扩展场景（如 data）：`meta = Some({"type":"data", "filename":"xxx"})`
    /// 后续扩展统一走 text 系列事件 + meta 区分，不再新增 type 类型。
    TextStart {
        /// 本组生命周期的唯一标识（Provider 分配的 UUID）
        message_id: String,
        /// 可选信封头，承载扩展元信息（字段不固定，最大灵活性）
        #[serde(skip_serializing_if = "Option::is_none")]
        meta: Option<Value>,
    },

    /// 文本增量块
    TextDelta {
        /// 关联的 message_id（与 TextStart 一致）
        message_id: String,
        /// 本次增量文本
        delta: String,
    },

    /// 文本输出结束
    TextEnd {
        /// 关联的 message_id
        message_id: String,
        /// 完整文本（Provider 从聚合结果填充，前端可用于校正累积的 delta）
        #[serde(skip_serializing_if = "Option::is_none")]
        whole: Option<String>,
    },

    // ── 推理内容生命周期（如 deepseek-reasoner 的思考过程）──

    /// 推理输出开始
    ReasonStart {
        /// 本组生命周期的唯一标识（Provider 分配的 UUID）
        message_id: String,
    },

    /// 推理增量块
    ReasonDelta {
        /// 关联的 message_id
        message_id: String,
        /// 本次增量推理文本
        delta: String,
    },

    /// 推理输出结束
    ReasonEnd {
        /// 关联的 message_id
        message_id: String,
    },

    // ── 工具调用生命周期 ──

    /// 工具调用开始
    ToolStart {
        /// 本组生命周期的唯一标识（= genai 返回的 tool_call_id）
        message_id: String,
        /// 工具名称
        tool_name: String,
    },

    /// 工具调用参数增量块
    ToolDelta {
        /// 关联的 message_id
        message_id: String,
        /// 本次增量的参数片段（JSON 字符串片段）
        delta: String,
    },

    /// 工具调用结束（参数已完整）
    ToolEnd {
        /// 关联的 message_id
        message_id: String,
    },
}
```

### StreamEventEnvelope（事件信封）

```rust
/// 流式事件信封——AgentStreamEvent + 传输元信息
///
/// 序列化后为扁平 JSON（`#[serde(flatten)]` 将 event 字段展开到顶层），
/// 便于 gateway 消费端按 `type` 字段路由处理。
///
/// # 示例序列化结果
/// ```json
/// {
///   "type": "text_delta",
///   "message_id": "a1b2c3d4-...",
///   "delta": "你好",
///   "conversation_id": 123,
///   "session_id": "uuid-xxx",
///   "turn": 0,
///   "sequence": 3,
///   "timestamp": 1699999999000
/// }
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamEventEnvelope {
    /// 语义事件（flatten 到顶层）
    #[serde(flatten)]
    pub event: AgentStreamEvent,

    /// 会话 ID（雪花 ID，用于 redis channel 路由）
    pub conversation_id: i64,

    /// 运行时 session ID（UUID，用于日志追踪）
    pub session_id: String,

    /// 当前推理轮次（从 0 开始）
    pub turn: usize,

    /// 事件序号（同一轮内全局递增，用于前端排序）
    pub sequence: u64,

    /// 事件时间戳（毫秒）
    pub timestamp: i64,
}
```

### 辅助方法

```rust
impl StreamEventEnvelope {
    /// 构造事件信封
    ///
    /// 自动填充 timestamp（调用 `base::now_millis()`）。
    /// `sequence` 由调用方（StreamEventSink）维护递增。
    pub fn new(
        event: AgentStreamEvent,
        conversation_id: i64,
        session_id: &str,
        turn: usize,
        sequence: u64,
    ) -> Self {
        // timestamp 用 crate::shared::models::base::now_millis()
        { ... }
    }
}
```

---

## 调用关系

```
GenaiProvider::chat_stream
  │ 首个 text chunk 到来时分配 message_id (UUID)
  │ sink.emit(TextStart { message_id, meta: None })
  │ sink.emit(TextDelta { message_id, delta: "你好" })
  │ ...
  │ 流结束，从聚合结果取完整文本
  │ sink.emit(TextEnd { message_id, whole: Some(完整文本) })
  ▼
StreamEventSink::emit(event)
  │ 包装为 StreamEventEnvelope::new(event, conv_id, session_id, turn, seq)
  │ serde_json::to_string(&envelope)
  ▼
shared::redis::publisher::publish(pool, channel, json_string)
  │ redis::cmd("PUBLISH")...
  ▼
Redis Pub/Sub  →  gateway 消费端（后续独立实现）
```

---

## 设计要点

1. **为什么需要 message_id？（核心修正）**
   - 前端靠 message_id 将 delta 归属到正确的 start，解决两个问题：
     - **丢包恢复**：如果 TextEnd 丢包，前端可用 message_id 判断「这个生命周期未关闭」，做超时兜底
     - **并发区分**：多个内容流并行时（如多消息并发输出），两个 TextStart 后收到 TextDelta，靠 message_id 明确归属
   - 没有它，前端需要引入大量工程化手段猜测边界，非常脆弱

2. **message_id 的生成规则**
   - `TextStart` / `ReasonStart`：Provider 在首个 chunk 到来时分配 UUID（`Uuid::new_v4()`）
   - `ToolStart`：直接复用 genai 返回的 `tool_call_id`（天然唯一，且与后续 `ContentBlock::ToolUse.id` 一致）
   - 一组 start/delta/end 内 message_id 不变，Provider 在循环中跟踪当前活跃的 message_id

3. **meta 信封头——为什么只在 TextStart 出现**
   - text 是通用内容流载体，后续扩展（如 data 产物流）统一走 text 系列 + meta 区分类型
   - reason 和 tool 有固定语义，不需要 meta——保持最小化
   - meta 只在 start 出现，delta/end 不重复（delta 只靠 message_id 关联回 start 的 meta）
   - `meta: Option<Value>` 字段不固定，最大灵活性；`#[serde(skip_serializing_if)]` 保证不传时不占空间
   - 当前 Provider 始终传 `meta: None`——这只是占位设计，后续通过中间件机制启用

4. **TextEnd 的 whole 字段**
   - Provider 从 genai 的 `capture_content` 聚合出完整文本，填入 whole
   - 前端可用 whole 校正累积的 delta（防止丢包导致内容不完整）
   - `Option<String>` + `skip_serializing_if`——异常终止时可不填

5. **为什么 event 和 envelope 分离？**
   - `AgentStreamEvent` 只含语义信息（「这是一段文本增量，属于 message_id xxx」），由 Provider 构造
   - `StreamEventEnvelope` 附加传输元信息（conversation_id / turn / sequence），由 Sink 构造
   - Provider 不应该关心 conversation_id 和 sequence——这些是传输层的事

6. **为什么放在 shared/schema 而不是 agent 层？**
   - agent 是生产端，gateway 是消费端，事件类型是两端的共享契约
   - 按架构规则，跨应用层共享的领域类型放 `shared/schema/`（与 `Message` / `ContentBlock` 同级）
   - gateway 当前不依赖 agent，通过 shared/schema 引入事件类型即可消费

7. **sequence 的作用**
   - redis pub/sub 不保证严格顺序，前端用 sequence 做兜底排序
   - sequence 在同一 turn 内全局递增（text delta 和 tool delta 共享计数器）
