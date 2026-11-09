# 02 store 旁路写方法族

## `src/agent/store.rs`（新增方法，模式对齐 `save_usage`）

```rust
/// 写一条交互日志（ADR-062 旁路观测）。失败由调用方 warn，不阻断推理。
pub async fn save_interaction_log(
    &self,
    batch: i32, turn: i32, seq: i32,
    role: &str, entry_type: &str,
    content: serde_json::Value,
    model_name: Option<&str>,
) -> anyhow::Result<()>
```

- 构造 `ai_interaction_log::ActiveModel`（tenant_id/user_id/conversation_id 取缓存身份，同 `save_usage`），`operator::insert`。

```rust
/// 批量写同一 turn 的多条日志（seq 由方法内按传入顺序 0..n 编号）
pub async fn save_interaction_logs(
    &self,
    batch: i32, turn: i32,
    entries: Vec<InteractionLogEntry>,   // store 内定义 struct { role, entry_type, content, model_name }
) -> ()
```

- 逐条调用 `save_interaction_log`，单条失败 warn 继续（旁路语义：部分丢失可接受，不阻断）。
- 提供便捷构造：`InteractionLogEntry::system_prompt(text)`、`request_messages(coords)`、`reasoning(text)`、`text(text)`、`tool_call(id,name,args)`、`tool_result(tool_use_id,content,is_error)`、`error(reason)`——content 的 jsonb 形状在各构造器内固定。
