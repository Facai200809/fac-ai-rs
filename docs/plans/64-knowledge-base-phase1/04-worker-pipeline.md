# 04 worker ingestion 流水线

## `src/worker/kb_pipeline.rs`（新建）

- `pub async fn reset_stale_kb(&db)`：启动时将 `parsing/chunking/embedding` 中 `updated_at` 超时的文档重置为 `uploaded`（worker 崩溃恢复，对齐 job::reset_stale_state 模式）。
- `pub async fn claim_pending_document(db) -> Option<kb_document::Model>`：`UPDATE ... SET status='parsing' WHERE id = (SELECT id FROM kb_documents WHERE status IN ('uploaded','failed'且retry_requested) AND deleted_at IS NULL ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED) RETURNING *`（原子 claim，多 worker 安全）。
- `pub async fn process_document(cfg, db, doc)`：

```rust
// 状态机（每步落库，失败短路置 failed + error）
set_status(parsing)
   let md = ParserRegistry::with_defaults().parse(RawDocument{...})?;   // 一期近似透传
set_status(chunking)
   let chunks = chunker::chunk_markdown(&md, &cfg.chunk);
   旧 chunk 软删（重跑场景）→ 批量 insert kb_chunk（不含 embedding）
set_status(embedding)
   for batch in chunks.batches(cfg.embedding_batch_size):
       let vecs = provider.embed(batch_texts).await?;
       UPDATE kb_chunks SET embedding = $v WHERE id = $id               // vector 列绑定 pgvector::Vector
   UPDATE kb_documents SET status='ready', embedding_model, embedding_dim, chunk_count, stale=false
```

- 失败：`status='failed'`，`error` 落错误串；`retry` API 将 failed 置回 `uploaded` 复跑。
- 模型变更重建（`stale`）：worker 主循环额外扫描 `stale = true AND status='ready'` → 仅从 chunk 表补跑 embedding 段（复用 chunk，不重新解析）。

## `src/worker/mod.rs`

- 主循环 claim 分支追加 kb 文档源：`run job → skill import job → kb 文档`；启动时调用 `reset_stale_kb`。
- skill import job 通道已有独立函数模式，对齐其写法。
