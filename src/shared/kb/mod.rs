//! 知识库核心域（ADR-064）。
//!
//! 解析插件（parser）→ 结构化切片（chunker）→ Embedding（embedding）→
//! 检索（retrieval，含三层门禁的服务层封装 service）。
//! 三期 KG 抽取与图存储见 kg / kg_store（ADR-067）。
//!
//! 依赖方向：本模块属 shared 层，只依赖 shared::models / shared::db / shared::config，
//! 不引 agent / gateway / worker。

pub mod chunker;
pub mod embedding;
pub mod kg;
pub mod kg_store;
pub mod parser;
pub mod pipeline;
pub mod rerank;
pub mod retrieval;
pub mod service;
pub mod tokenizer;

/// 解析产物的统一 Markdown 中间格式（ADR-064 决策 2）。
///
/// 这是格式扩展之间唯一稳定的契约点：一期仅 MarkdownParser（透传 + 规范化），
/// 二期 PDF/DOCX/HTML 解析器必须输出本格式，下游（切片 → embedding → 入库 → 检索）零改动。
#[derive(Clone, Debug)]
pub struct NormalizedMarkdown {
    pub content: String,
}
