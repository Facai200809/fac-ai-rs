# 步骤 2：关键词通道与 RRF 融合

> 文件：`src/shared/kb/retrieval.rs`、`src/test/unit/kb_test.rs`
> 依赖：步骤 1

## 目标

新增关键词检索 stage（tsvector @@ query + ts_rank_cd），实现 RRF 融合纯函数，SearchHit 携带通道分数。

## 核心定义

```rust
/// SearchHit 增加通道明细（融合与命中测试共用）
pub struct SearchHit {
    // ...原字段不变
    pub vector_score: Option<f64>,  // cosine 相似度（关键词通道为 None）
    pub keyword_score: Option<f64>, // ts_rank_cd（向量通道为 None）
    pub fused_score: Option<f64>,   // RRF 分（仅混合检索总入口填充）
    pub rerank_score: Option<f64>,  // rerank 分（步骤 4 填充）
}

/// 关键词通道（pgvector FTS，ADR-065 决策 2）
pub struct KeywordRetrievalStage;
#[async_trait]
impl RetrievalStage for KeywordRetrievalStage {
    fn dim(&self) -> u32 { 0 }
    async fn search(&self, db, req: &SearchRequest) -> Result<Vec<SearchHit>> { ... }
}

/// RRF 融合（纯函数，ADR-065 决策 1）
pub fn rrf_fuse(channels: &[Vec<SearchHit>], k: u32) -> Vec<SearchHit> { ... }
```

关键词 SQL 骨架：

```sql
SELECT c.id AS chunk_id, ..., ts_rank_cd(c.content_tsv, query) AS keyword_score
FROM kb_chunks c, websearch_to_tsquery('simple', $1) query
JOIN kb_documents d / kb k（同向量通道过滤口径）
WHERE c.content_tsv @@ query AND c.tenant_id = $2 AND c.kb_id = ANY($3) AND ...
ORDER BY keyword_score DESC LIMIT $4
```

## 调用关系

```
SearchRequest → KeywordRetrievalStage（tokens_to_tsquery）→ hits(keyword_score)
VectorRetrievalStage → hits(vector_score)
        └────── rrf_fuse(channels, k=60) → 融合序 hits(fused_score)
```

## 设计要点

1. RRF 基于排名不基于分数（量纲不可比，二次调研 §1.1）；k=60 固定常量。
2. 关键词通道 dim()=0，不参与维度选列；tokens 为空（query 无有效词元）时返回空集。
3. `score` 字段保留为「最终排序分」（融合后= fused，单通道=通道分），`kb_search` 工具与既有消费方无感。
