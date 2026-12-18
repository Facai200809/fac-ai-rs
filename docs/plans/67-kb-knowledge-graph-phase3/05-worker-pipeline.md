# 05 worker 流水线段 + gateway

## `worker/kb_pipeline.rs`

`process_document_inner` 完成 embedding、置 ready **之后**追加增强段（失败不影响 ready）：

```
if kb_row.kg_enabled && kg_cfg_ready(kb_cfg) {
    if let Err(e) = extract_kg(...) {
        tracing::warn!(document_id, error=%e, "KG 抽取失败：文档已 ready，仅图增强缺失");
    }
}
```

- 抽取前按 `kb_chunk_entities WHERE document_id 的 chunk` 反查跳过已建图 chunk（增量/重跑不重复付费）。
- 文档软删/重跑：旧 chunk 软删时其映射行随检索过滤（JOIN chunks deleted_at IS NULL）天然失效；rebuild 入口（重传同文档）在 chunking 段软删 chunk 后同步软删其 `kb_chunk_entities` 映射，避免旧映射污染新 chunk 复用 seq。简单口径：`extract_kg` 内对 (kb_id, chunk_id) 已存在映射即跳过，chunk 重切后 chunk_id 是新雪花 id，不会冲突。

## gateway hit-test

`KbHitTestHit` 增 `kg_score: Option<f64>` 序列化（None → null），由 `SearchHit.kg_score` 透传；`KbHitTestRequest` 不变。

## kb_search 工具（agent）

签名不变；`SearchHit` 序列化输出增 kg_score 字段（工具 JSON 明细扩展，属增量兼容）。
