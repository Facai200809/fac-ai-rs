# 步骤 4：RerankProvider

> 文件：`src/shared/kb/rerank.rs`、`src/shared/kb/mod.rs`、`src/shared/config/loader.rs`、`src/shared/kb/service.rs`
> 依赖：步骤 3

## 目标

可选 rerank 精排段：trait + Jina/Cohere/BGE 兼容 HTTP 实现 + Noop 兜底；配置驱动接入 KbService。

## 核心定义

```rust
// src/shared/kb/rerank.rs
pub struct RerankHit { pub index: usize, pub score: f32 }
#[async_trait]
pub trait RerankProvider: Send + Sync {
    /// query + 候选文本 → (index, score) 列表（降序）；失败 Err 由调用方降级
    async fn rerank(&self, query: &str, candidates: &[String], top_n: usize)
        -> anyhow::Result<Vec<RerankHit>>;
}
pub struct NoopReranker;                                  // 恒 Err（未配置）
pub struct HttpRerankProvider { base_url, api_key, model, client, timeout } // POST {base_url}/rerank
```

KbConfig 增加：`rerank-enable`(false) / `rerank-base-url` / `rerank-api-key` / `rerank-model`。

`KbService` 增 `reranker: Option<Arc<dyn RerankProvider>>`：启用时对融合候选（≤ recall_n 条）调用 rerank，重排后取 top_k，`rerank_score`/`score` 回填；**任何错误降级为 RRF 序 + warn，检索不失败**（二次调研 §2.2）。

## 调用关系

```
KbService::search_for_agent → rrf_fuse hits
  └→ reranker.rerank(query, contents, top_k)
       ├→ Ok  → 按 index 重排 hits，score=rerank_score
       └→ Err → 保持 RRF 序 + tracing::warn
```

## 设计要点

1. 与 `EmbeddingProvider` 同构的 trait + 兼容端点形态（三家 API 同构：`{model, query, documents, top_n}` → `results[{index, relevance_score}]`）。
2. 缺省关闭（rerank-enable=false）→ 升级零破坏、无额外往返。
3. candidates 顺序即 hits 顺序，index 映射由调用方负责。
