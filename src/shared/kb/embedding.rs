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

/// 从配置构建 provider（一期仅 openai-compat 一种）。
pub fn from_config(cfg: &KbConfig) -> anyhow::Result<std::sync::Arc<dyn EmbeddingProvider>> {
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
