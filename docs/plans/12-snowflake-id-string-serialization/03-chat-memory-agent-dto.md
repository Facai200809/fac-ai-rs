# 步骤 3：chat / memory / agent 模块 DTO 字段标注

> 文件：`src/shared/schema/chat.rs`、`memory.rs`、`agent.rs`
> 依赖：[步骤 1](./01-serialize-helpers.md)（可与步骤 2 并行）

---

## 目标

为 chat / memory / agent 三个模块的响应 DTO 雪花 ID 字段加双标注（`serialize_with` + `schema(value_type)`）。

---

## 受影响字段清单

| DTO（文件） | 雪花 ID 字段（i64） | Option 雪花 ID 字段 |
|--------------|---------------------|----------------------|
| `Conversation`（chat.rs） | `id`, `tenant_id`, `user_id` | — |
| `MessageRecord`（chat.rs） | `id`, `tenant_id`, `conversation_id` | — |
| `MemoryRecord`（memory.rs） | `id`, `tenant_id`, `entity_id` | `source_conversation_id`、`conversation_id`（均 Option<i64>） |
| `ToolExecutionRecord`（agent.rs） | `id`, `tenant_id`, `conversation_id` | — |

> 注：`MemoryRecord.expires_at: Option<i64>` 语义为过期毫秒时间戳，**不动**。

---

## 核心定义（Option 雪花 ID 标注）

MemoryRecord 含多个 Option 雪花 ID 外键：

```rust
#[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_opt_snowflake_id")]
#[schema(value_type = Option<String>)]
pub source_conversation_id: Option<i64>,

#[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_opt_snowflake_id")]
#[schema(value_type = Option<String>)]
pub conversation_id: Option<i64>,
```

非 Option 字段标注方式与步骤 2 一致。

---

## 调用关系

```
gateway handler → 返回 Conversation / MessageRecord / MemoryRecord / ToolExecutionRecord DTO
    └── serde 序列化 → 命中字段 serialize_with → 输出 string
    └── From<Model>（model_dto! 宏 / 手写）→ 字段 i64 不变
```

---

## 设计要点

1. **MessageRecord 手写 From 不受影响**：其 `From<Model>` 是手写实现（content 需 `serde_json::from_value` 转换），字段类型保持 i64，标注不影响转换逻辑。
2. **MemoryRecord 三个 From 实现零改动**：cold / warm / hot 三个 `From<Model>` 实现字段类型 i64 不变，无需改动。
3. **expires_at 是时间戳不转**：`MemoryRecord.expires_at: Option<i64>` 为过期毫秒时间戳，保持数字（契约 §6）。
4. **请求 DTO 不动**：`CreateMessageRequest` / `CreateMemoryRequest` / `CreateConversationRequest` 等仅 Deserialize，不标注。
