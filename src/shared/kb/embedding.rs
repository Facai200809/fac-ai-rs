//! Embedding 服务抽象（ADR-064 决策 4）。
//!
//! `EmbeddingProvider` trait 与现有 LLM provider 层同构：配置化切换。
//! 一期实现 OpenAI 兼容 `/v1/embeddings` 端点（覆盖 OpenAI/Jina/阿里/智谱/
//! Ollama/TEI 等兼容服务）。入库记录模型名与维度；换模型必须全量重建向量。

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::shared::config::loader::KbConfig;

/// Embedding provider 抽象。
#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    /// 模型名（入库回填 kb_documents.embedding_model）
    fn model(&self) -> &str;
    /// 向量维度（入库回填 kb_documents.embedding_dim；HNSW 检索按 cosine）
    fn dim(&self) -> u32;
    /// 批量向量化：输入 n 条文本，输出 n 条向量（顺序对应）
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>>;
}

/// OpenAI 兼容 `/v1/embeddings` 实现。
#[derive(Clone, Debug)]
pub struct OpenAiCompatEmbedding {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub dim: u32,
    pub batch_size: usize,
    pub client: reqwest::Client,
}

#[derive(Serialize, Debug)]
struct EmbeddingsRequest<'a> {
    model: &'a str,
    input: &'a [String],
    /// 显式声明输出维度（OpenAI / 智谱等兼容端点支持；不支持的兼容服务端
    /// 一般忽略未知字段）。智谱 Embedding-3 缺省输出 2048 维，必须带上此参数
    /// 才能得到与模型库标注一致的维度。
    dimensions: u32,
}

#[derive(Deserialize, Debug)]
struct EmbeddingsResponse {
    data: Vec<EmbeddingsDataItem>,
}

#[derive(Deserialize, Debug)]
struct EmbeddingsDataItem {
    embedding: Vec<f32>,
    index: usize,
}

#[async_trait]
impl EmbeddingProvider for OpenAiCompatEmbedding {
    fn model(&self) -> &str {
        &self.model
    }

    fn dim(&self) -> u32 {
        self.dim
    }

    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/embeddings", self.base_url.trim_end_matches('/'));
        let mut out: Vec<Vec<f32>> = Vec::with_capacity(texts.len());
        for batch in texts.chunks(self.batch_size.max(1)) {
            let resp = self
                .client
                .post(&url)
                .bearer_auth(&self.api_key)
                .json(&EmbeddingsRequest {
                    model: &self.model,
                    input: batch,
                    dimensions: self.dim,
                })
                .timeout(std::time::Duration::from_secs(120))
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("embedding 请求失败（{url}）：{e}"))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                let body: String = body.chars().take(500).collect();
                anyhow::bail!("embedding 请求失败：HTTP {status}，body：{body}");
            }
            let parsed: EmbeddingsResponse = resp
                .json()
                .await
                .map_err(|e| anyhow::anyhow!("embedding 响应解析失败：{e}"))?;
            let mut items = parsed.data;
            items.sort_by_key(|d| d.index);
            if items.len() != batch.len() {
                anyhow::bail!(
                    "embedding 返回数量不匹配：期望 {}，实际 {}",
                    batch.len(),
                    items.len()
                );
            }
            for item in items {
                if item.embedding.len() as u32 != self.dim {
                    anyhow::bail!(
                        "embedding 维度不匹配：配置 dim={}，实际 dim={}（请检查 [kb].embedding-dim 配置与模型输出一致）",
                        self.dim,
                        item.embedding.len()
                    );
                }
                out.push(item.embedding);
            }
        }
        Ok(out)
    }
}

/// 一期支持的 embedding 维度集合（pgvector HNSW 要求固定维度列，每个支持的
/// 维度在 kb_chunks 有对应向量列：1024 → `embedding`，2048 → `embedding_2048`，
/// 见 ADR-064 修订 2026-11-20）。
pub const KB_EMBEDDING_DIMS: [u32; 2] = [1024, 2048];

/// 维度是否受支持。
pub fn is_supported_dim(dim: u32) -> bool {
    KB_EMBEDDING_DIMS.contains(&dim)
}

/// 维度对应的 kb_chunks 向量列名（raw SQL 写入/检索按此选列）。
pub fn dim_column(dim: u32) -> &'static str {
    match dim {
        2048 => "embedding_2048",
        _ => "embedding",
    }
}

/// 解析某个知识库可用的 embedding provider（ADR-064 修订：模型统一纳管）。
///
/// 优先级：
/// 1. `kb_model_id = Some`：联表 `llm_models` ⋈ `llm_providers`，RSA 私钥解密
///    api-key（与 chat 端点同机制，密钥不落配置/日志），维度取模型库标注
///    `embedding_dim`（必须 ∈ [`KB_EMBEDDING_DIMS`]，与向量列/HNSW 索引一致）；
/// 2. `None`：回退 `[kb]` 配置段内联 provider（本地 Ollama/TEI 等免纳管场景）。
pub async fn resolve_provider(
    db: &sea_orm::DatabaseConnection,
    kb_model_id: Option<i64>,
    cfg: &KbConfig,
    private_key_pem: Option<&str>,
) -> anyhow::Result<std::sync::Arc<dyn EmbeddingProvider>> {
    let Some(model_id) = kb_model_id else {
        return from_config(cfg);
    };
    let private_key = private_key_pem
        .filter(|p| !p.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("知识库绑定了模型库 embedding 模型，但缺少 [llm] private-key-pem，无法解密 api-key"))?;

    use crate::shared::auth::rsa_decrypt_private;
    use crate::shared::models::llm::llm_model::{self, Entity as LlmModelEntity};
    use crate::shared::models::llm::llm_provider::{self, Entity as LlmProviderEntity};
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

    let model = LlmModelEntity::find_by_id(model_id)
        .filter(llm_model::Column::DeletedAt.is_null())
        .one(db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("embedding 模型 model_id={model_id} 不存在或已删除"))?;
    let provider = LlmProviderEntity::find_by_id(model.provider_id)
        .filter(llm_provider::Column::DeletedAt.is_null())
        .one(db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("embedding 模型的 provider {} 不存在或已删除", model.provider_id))?;
    let dim = model
        .embedding_dim
        .ok_or_else(|| anyhow::anyhow!(
            "模型 {} 未标注 embedding_dim（请在模型管理页为 embedding 模型填写维度）",
            model.model_name
        ))?;
    let dim = u32::try_from(dim).map_err(|_| anyhow::anyhow!("embedding_dim 非法：{dim}"))?;
    if !is_supported_dim(dim) {
        anyhow::bail!(
            "模型 {} 的 embedding_dim={dim} 暂不支持（一期支持 {} 维 embedding 模型）",
            model.model_name,
            KB_EMBEDDING_DIMS.map(|d| d.to_string()).join(" / ")
        );
    }
    let api_key = rsa_decrypt_private(&provider.api_key_ciphertext, private_key)
        .map_err(|e| anyhow::anyhow!("解密 provider({}) api-key 失败：{e}", provider.name))?;

    Ok(std::sync::Arc::new(OpenAiCompatEmbedding {
        base_url: provider.base_url,
        api_key,
        model: model.model_name,
        dim,
        batch_size: cfg.embedding_batch_size,
        client: reqwest::Client::new(),
    }))
}

/// 从配置构建 provider（一期仅 openai-compat 一种）。
pub fn from_config(cfg: &KbConfig) -> anyhow::Result<std::sync::Arc<dyn EmbeddingProvider>> {
    if !is_supported_dim(cfg.embedding_dim) {
        anyhow::bail!(
            "[kb].embedding-dim={} 暂不支持（一期支持 {} 维）",
            cfg.embedding_dim,
            KB_EMBEDDING_DIMS.map(|d| d.to_string()).join(" / ")
        );
    }
    match cfg.embedding_provider.as_str() {
        "openai-compat" => Ok(std::sync::Arc::new(OpenAiCompatEmbedding {
            base_url: cfg.embedding_base_url.clone(),
            api_key: cfg.embedding_api_key.clone(),
            model: cfg.embedding_model.clone(),
            dim: cfg.embedding_dim,
            batch_size: cfg.embedding_batch_size,
            client: reqwest::Client::new(),
        })),
        other => anyhow::bail!("未知 embedding provider：{other}（一期仅支持 openai-compat）"),
    }
}
