# 04 KG 检索通道（shared/kb/retrieval.rs + service.rs）

## `KgRetrievalStage`（retrieval.rs）

```rust
pub struct KgRetrievalStage {
    pub rewriter: Arc<dyn KgQueryRewriter>,
    pub provider: Arc<dyn EmbeddingProvider>,   // 实体/查询向量化，同 kb 绑定模型
}
```

`search(db, req)`（门禁口径与向量/关键词通道完全一致）：
1. `rewriter.keywords(query)` → Err 则返回 Ok(vec![])（降级，warn 由 service 记）。
2. local+global 关键词各 embed，批量 `SELECT id FROM kb_entities WHERE kb_id=ANY($白名单) AND tenant_id AND deleted_at IS NULL AND {dim_col} IS NOT NULL ORDER BY {dim_col} <=> $qvec LIMIT 20`（每个关键词向量一次，按相似度合并排序）；关系表按 keywords 数组向量匹配可简化为：命中关系 → 两端实体一并并入命中集合（一跳邻接）。
3. 命中实体 → 一跳邻接（`kb_entity_relations` 自连接 src/dst）→ 并入实体集（上限，如 50）。
4. 实体集 → `kb_chunk_entities` 回链 chunk（`JOIN kb_chunks/kb_documents` 同口径过滤 + `status='ready' AND stale=false`）→ `SELECT DISTINCT ON (chunk_id)` 按命中实体 best 相似度排序，LIMIT recall_n。
5. 组装 `SearchHit { score: best_sim, kg_score: Some(best_sim), vector_score/keyword_score: None }`。

## service.rs 挂接

- `KbService` 增 `kg: Option<Arc<KgRuntime>>`（`build_service` 按 `kg_enable && kb.kg_enabled && kg-model/base-url 非空` 构造；`build_service_with_stage` 维持 None → kbval 既有路径零变化）。
- `hybrid_search_kb`：`kg-enable` 且 kb_row.kg_enabled 时把 KG 通道 push 进 channels（失败 warn + 跳过，不影响其余通道）；`KgRuntime` 内含 LlmKgClient(rewriter) + embedding provider（与向量通道同 provider）。
- 无 embedding 通道可用时（`--no-vector`）KG 通道同样跳过（无 provider 无从向量化）。

## SearchHit / hit-test

`SearchHit` 增 `pub kg_score: Option<f64>`（既有构造点补 None）；gateway `KbHitTestHit` 增 `kg_score` 透出。
