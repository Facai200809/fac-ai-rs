# 01 models 与 migration

## `src/shared/models/kb.rs`（新建）

```rust
pub mod kb { entity_base_with_tenant!("kb", {
    name: String, description: Option<String>,
}) }

pub mod kb_document { entity_base_with_tenant!("kb_documents", {
    kb_id: i64,
    title: String,
    content: String,              // 原始 markdown（一期上传即入库）
    status: String,               // uploaded/parsing/chunking/embedding/ready/failed
    error: Option<String>,        // 失败原因（failed 时）
    embedding_model: Option<String>,
    embedding_dim: Option<i32>,
    chunk_count: i32,
    stale: bool,                  // embedding 模型变更 → true，待重建
}) }

pub mod kb_chunk { entity_base_with_tenant!("kb_chunks", {
    kb_id: i64, document_id: i64,
    seq: i32,                     // 文档内序号
    content: String,
    heading_path: Vec<String>,    // text[]，标题层级路径
    char_start: i32, char_end: i32,
    embedding: Option<pgvector::Vector>,  // vector 列
}) }

pub mod agent_kb_binding { entity_base_with_tenant!("agent_kb_bindings", {
    agent_id: i64, kb_id: i64, enabled: bool,
}) }
```

- `mod.rs` 追加 `pub mod kb;`。
- `Cargo.toml`：sea-orm features 追加 `"postgres-vector"`。

## `src/migration/m20261118_000001_knowledge_base.rs`（新建）

- `up`：
  1. `conn.execute_unprepared("CREATE EXTENSION IF NOT EXISTS vector")`（环境不可装时失败信息明确提示部署约束）。
  2. 建 4 表（对齐 `entity_base_with_tenant` 字段：id BIGINT PK、tenant_id BIGINT、created_at/updated_at BIGINT、deleted_at BIGINT NULL）。
  3. 索引：`idx_kb_chunks_doc`（document_id）、`idx_kb_chunks_kb`（kb_id）、`idx_kb_documents_kb`（kb_id）、`idx_agent_kb_bindings_agent`（agent_id, kb_id）；raw SQL：`CREATE INDEX IF NOT EXISTS idx_kb_chunks_hnsw ON kb_chunks USING hnsw (embedding vector_cosine_ops)`。
  4. partial 约束：向量检索一律走 raw SQL（带 `deleted_at IS NULL` 与 kb/tenant 过滤）。
- `down`：drop 4 表。
- `mod.rs` 注册迁移。
