# 01 迁移与实体

## `src/shared/models/observability.rs`（新建）

```rust
pub mod ai_interaction_log {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("ai_interaction_logs", {
        conversation_id: i64,
        user_id: i64,
        batch: i32,
        turn: i32,
        seq: i32,                    // turn 内序号，从 0 递增
        role: String,                // system / user / assistant / tool
        entry_type: String,          // system_prompt / request_messages / reasoning / text / tool_call / tool_result / error
        content: serde_json::Value,  // jsonb，不截断
        model_name: Option<String>,
    });
    // Relation: Conversation（chat::conversation）、Tenant（system::tenant），写法对齐 usage.rs
}
```

- `src/shared/models/mod.rs` 增加 `pub mod observability;`。

## `src/migration/m20261110_000001_ai_interaction_logs.rs`（新建）

伪代码对齐 `m20261104_000001_llm_usage_records.rs`：

- `up`：建表（id BIGINT 主键、tenant_id BIGINT、conversation_id BIGINT、user_id BIGINT、batch INT、turn INT、seq INT、role VARCHAR(32)、entry_type VARCHAR(32)、content JSONB、model_name VARCHAR(128) NULL、created_at BIGINT、updated_at BIGINT、deleted_at BIGINT NULL）
  + `idx_ai_interaction_logs_trace`（conversation_id, batch, turn）
  + `idx_ai_interaction_logs_user`（tenant_id, user_id）
- `down`：drop 表（索引随表删）。

## `src/migration/mod.rs`

- 向量追加 `Box::new(m20261110_000001_ai_interaction_logs::Migration)`（对齐既有增量条目写法）。
