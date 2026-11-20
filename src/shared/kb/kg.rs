//! 三期知识图谱抽取器占位 trait（ADR-064 决策 8）。
//!
//! 一期不实现任何具体抽取器：只固化"流水线可选 stage"的接口形状，
//! 使三期接入 LightRAG 式实体/关系抽取时无需改动流水线骨架——
//! 输入为一期已落库的存量 chunk（kb_chunks），保证可补跑、不重传文档。

use crate::shared::kb::chunker::Chunk;

/// KG 实体/关系抽取器占位接口（三期实现）。
#[async_trait::async_trait]
pub trait KgExtractor: Send + Sync {
    /// 对一批 chunk 抽取实体与关系，输出结构化结果（三期定 schema）。
    async fn extract(&self, chunks: &[Chunk]) -> anyhow::Result<serde_json::Value>;
}
