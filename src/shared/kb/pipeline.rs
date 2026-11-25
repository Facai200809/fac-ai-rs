//! ingestion 流水线的存储段（ADR-064 决策 5 / ADR-065 复用下沉）。
//!
//! `insert_chunks` / `embed_chunks` 原 worker 侧实现下沉到 shared：worker 状态机
//! 与 kbval 验证模块（ADR-065 决策 5）共用同一写入路径，评测与生产同源。
//! 本模块只做纯存储动作，不含状态机与 claim 逻辑（仍归 worker）。

use sea_orm::{ConnectionTrait, DatabaseConnection, Set, Statement};
use std::sync::Arc;

use crate::shared::kb::chunker::Chunk;
use crate::shared::kb::embedding::EmbeddingProvider;
use crate::shared::models::base;
use crate::shared::models::kb::kb_chunk;

/// 把切片批量插入 kb_chunks（不含 embedding，由 embed 段回写；
/// FTS tokens 在此一并写入，与检索查询分词同一函数，ADR-065）。
pub async fn insert_chunks(
    db: &DatabaseConnection,
    tenant_id: i64,
    kb_id: i64,
    document_id: i64,
    chunks: &[Chunk],
) -> anyhow::Result<()> {
    for c in chunks {
        let active = kb_chunk::ActiveModel {
            tenant_id: Set(tenant_id),
            kb_id: Set(kb_id),
            document_id: Set(document_id),
            seq: Set(c.seq),
            content: Set(c.content.clone()),
            heading_path: Set(c.heading_path.clone()),
            char_start: Set(c.char_start as i32),
            char_end: Set(c.char_end as i32),
            embedding: Set(None),
            // FTS tokens（ADR-065）：与检索侧查询分词同一函数，保证口径一致
            content_tokens: Set(crate::shared::kb::tokenizer::tokenize_for_fts(&c.content)),
            ..Default::default()
        };
        crate::shared::db::operator::insert(db, active).await?;
    }
    Ok(())
}

/// 向量化一批 chunk 并回写 kb_chunks.embedding。
///
/// 分批调用 provider；批内任一失败即短路（整篇 failed，可从 chunk 表补跑）。
pub async fn embed_chunks(
    db: &DatabaseConnection,
    provider: Arc<dyn EmbeddingProvider>,
    kb_dim: i32,
    document_id: i64,
    chunks: &[Chunk],
) -> anyhow::Result<()> {
    if chunks.is_empty() {
        return Ok(());
    }
    // 维度选列（ADR-064 修订 2026-11-20）：1024 → embedding，2048 → embedding_2048
    //（列名来自常量映射，非用户输入）；换维度后旧列留旧值，检索按 kb.embedding_dim 选列。
    let col = crate::shared::kb::embedding::dim_column(provider.dim());
    debug_assert_eq!(col, crate::shared::kb::embedding::dim_column(kb_dim as u32));
    // 按 chunk.content 顺序批量 embed，再逐条回写（seq ↔ chunk 行按 seq 对齐）
    let texts: Vec<String> = chunks.iter().map(|c| c.content.clone()).collect();
    let vectors = provider.embed(&texts).await?;
    if vectors.len() != chunks.len() {
        anyhow::bail!(
            "embedding 数量与 chunk 数量不一致：{} vs {}",
            vectors.len(),
            chunks.len()
        );
    }
    for (chunk, vec) in chunks.iter().zip(vectors) {
        let sql = format!(
            "UPDATE kb_chunks SET {col} = $1, updated_at = $2
             WHERE document_id = $3 AND seq = $4 AND deleted_at IS NULL"
        );
        let stmt = Statement::from_sql_and_values(
            db.get_database_backend(),
            sql,
            [
                pgvector::Vector::from(vec).into(),
                base::now_millis().into(),
                document_id.into(),
                chunk.seq.into(),
            ],
        );
        db.execute_raw(stmt).await?;
    }
    Ok(())
}

/// KG 抽取段（ADR-067 决策 1/6）：chunk → LLM 实体/关系抽取 → 三表落库。
///
/// worker 与 kbval 共用入口。抽取前按 `kb_chunk_entities` 反查跳过已建图
/// chunk（增量/重跑不重复付费）；失败 Err 上抛，由调用方决定降级语义
///（worker：文档已 ready，仅图增强缺失，warn 不阻塞）。
#[allow(clippy::too_many_arguments)]
pub async fn extract_kg(
    db: &DatabaseConnection,
    extractor: &dyn crate::shared::kb::kg::KgExtractor,
    provider: Arc<dyn EmbeddingProvider>,
    kb_cfg: &crate::shared::config::loader::KbConfig,
    tenant_id: i64,
    kb_id: i64,
    document_id: i64,
    chunks: &[Chunk],
) -> anyhow::Result<(usize, usize)> {
    let results = extractor.extract(chunks).await?;
    crate::shared::kb::kg_store::apply_extract(
        db,
        provider.as_ref(),
        tenant_id,
        kb_id,
        document_id,
        chunks,
        &results,
        kb_cfg.kg_similarity_threshold,
    )
    .await
}
