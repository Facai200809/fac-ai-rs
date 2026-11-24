//! Rerank 精排 provider（ADR-065 决策 3）。
//!
//! 与 `EmbeddingProvider` 同构的 provider 抽象：Jina / Cohere / SiliconFlow(BGE) 等
//! 兼容端点共用同一 API 形态——`POST {base}/rerank`，请求 `{model, query, documents, top_n}`，
//! 返回 `results: [{index, relevance_score}]`（降序）。
//!
//! 语义约束：rerank **不得成为检索链路可用性单点**——任何错误由调用方
//! （`service.rs`）降级为 RRF 序 + warn 日志，缺省配置不启用（零额外往返）。

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// 单条精排结果：候选下标（对应传入 documents 顺序）与相关性分数（越大越相关）。
#[derive(Clone, Debug)]
pub struct RerankHit {
    pub index: usize,
    pub score: f32,
}

/// Rerank provider 抽象（ADR-065 决策 3）。
#[async_trait]
pub trait RerankProvider: Send + Sync {
    /// provider 名（日志用）
    fn name(&self) -> &str;
    /// query + 候选文本 → (index, score) 列表（按 score 降序）；失败 Err 由调用方降级。
    async fn rerank(
        &self,
        query: &str,
        candidates: &[String],
        top_n: usize,
    ) -> anyhow::Result<Vec<RerankHit>>;
}

/// 未配置 rerank 时的兜底实现：恒返回 Err（调用方降级 RRF 序）。
pub struct NoopReranker;

#[async_trait]
impl RerankProvider for NoopReranker {
    fn name(&self) -> &str {
        "noop"
    }
    async fn rerank(&self, _q: &str, _c: &[String], _n: usize) -> anyhow::Result<Vec<RerankHit>> {
        anyhow::bail!("rerank 未配置")
    }
}

/// Jina/Cohere/BGE 兼容 `/rerank` HTTP 实现。
#[derive(Clone, Debug)]
pub struct HttpRerankProvider {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub client: reqwest::Client,
}

#[derive(Serialize, Debug)]
struct RerankRequest<'a> {
    model: &'a str,
    query: &'a str,
    documents: &'a [String],
    top_n: usize,
}

#[derive(Deserialize, Debug)]
struct RerankResponse {
    results: Vec<RerankResultItem>,
}

#[derive(Deserialize, Debug)]
struct RerankResultItem {
    index: usize,
    relevance_score: f32,
}

#[async_trait]
impl RerankProvider for HttpRerankProvider {
    fn name(&self) -> &str {
        "http-compat"
    }

    async fn rerank(
        &self,
        query: &str,
        candidates: &[String],
        top_n: usize,
    ) -> anyhow::Result<Vec<RerankHit>> {
        if candidates.is_empty() || query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/rerank", self.base_url.trim_end_matches('/'));
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
            .timeout(Duration::from_secs(10))
            .json(&RerankRequest {
                model: &self.model,
                query,
                documents: candidates,
                top_n,
            })
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("rerank 请求失败: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            let head = body.chars().take(200).collect::<String>();
            anyhow::bail!("rerank 端点返回 {status}: {head}");
        }
        let parsed: RerankResponse = resp
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("rerank 响应解析失败: {e}"))?;
        Ok(parsed
            .results
            .into_iter()
            .filter(|r| r.index < candidates.len())
            .map(|r| RerankHit {
                index: r.index,
                score: r.relevance_score,
            })
            .collect())
    }
}
