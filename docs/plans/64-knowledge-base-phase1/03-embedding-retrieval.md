# 03 embedding 与检索服务

## `src/shared/kb/embedding.rs`

```rust
#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    fn model(&self) -> &str;
    fn dim(&self) -> u32;
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>>;
}

/// OpenAI 兼容 /v1/embeddings 实现（覆盖 OpenAI/Jina/阿里/智谱/Ollama/TEI）
pub struct OpenAiCompatEmbedding { pub base_url: String, pub api_key: String, pub model: String, pub dim: u32, pub client: reqwest::Client }
```

- 批量调用（每批 ≤ 32 条，可配置 batch 大小），失败带上下文 Err。
- `pub fn from_config(cfg: &KbConfig) -> anyhow::Result<Arc<dyn EmbeddingProvider>>`。

## `src/shared/kb/retrieval.rs`

```rust
/// 检索阶段抽象（二期在此插入 KgRetrievalStage / 混合检索，参与融合）
#[async_trait]
pub trait RetrievalStage: Send + Sync {
    async fn search(&self, req: &SearchRequest) -> anyhow::Result<Vec<SearchHit>>;
}
pub struct SearchRequest { pub tenant_id: i64, pub kb_ids: Vec<i64>, pub query: String, pub top_k: usize }
pub struct SearchHit { pub kb_id: i64, pub document_id: i64, pub chunk_id: i64, pub seq: i32, pub content: String, pub heading_path: Vec<String>, pub document_title: String, pub score: f32 }
```

`VectorRetrievalStage`（一期唯一实现）：
1. `embed(query)` → query 向量；
2. raw SQL：`SELECT c.*, d.title, 1 - (c.embedding <=> $q) AS score FROM kb_chunks c JOIN kb_documents d ON ... WHERE c.deleted_at IS NULL AND d.deleted_at IS NULL AND d.status = 'ready' AND c.tenant_id = $tenant AND c.kb_id = ANY($kb_ids) AND c.embedding IS NOT NULL ORDER BY c.embedding <=> $q LIMIT $top_k`（存储层过滤硬约束：kb 白名单 + tenant，见 ADR-064 决策 6.3）；
3. 向量以 `pgvector::Vector` 参数绑定（sea-orm postgres-vector）。

## 门禁服务层封装 `src/shared/kb/service.rs`

```rust
pub struct KbService { db: DatabaseConnection, provider: Arc<dyn EmbeddingProvider>, stage: Arc<dyn RetrievalStage> }
impl KbService {
    /// 门禁第 2 层：以 agent_kb_bindings 为准做白名单校验；越权 → Err + warn! 告警日志
    pub async fn assert_agent_kbs(&self, tenant_id: i64, agent_id: i64, kb_ids: &[i64]) -> anyhow::Result<Vec<i64>>;
    pub async fn allowed_kb_ids(&self, tenant_id: i64, agent_id: i64) -> anyhow::Result<Vec<i64>>;
    pub async fn search_for_agent(&self, tenant_id: i64, agent_id: i64, query: &str, top_k: usize) -> anyhow::Result<Vec<SearchHit>>;
}
```

## config `[kb]` 段 `src/shared/config/loader.rs`

```rust
pub struct KbConfig {
    pub enable: bool,                       // 默认 false；关闭时 agent 不装配 kb_search
    pub embedding_provider: String,         // 一期仅 "openai-compat"
    pub embedding_base_url: String,
    pub embedding_api_key: String,
    pub embedding_model: String,
    pub embedding_dim: u32,                 // 默认 1024
    pub embedding_batch_size: usize,        // 默认 32
    pub search_top_k: usize,                // 默认 5
    pub chunk_max_chars: usize, pub chunk_overlap_chars: usize,
}
```
