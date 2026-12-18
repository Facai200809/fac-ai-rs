//! Worker 侧知识库 ingestion 流水线（ADR-064 决策 5）。
//!
//! 状态机：uploaded → parsing → chunking → embedding → ready / failed。
//! 每步落库、失败短路、错误可追溯；多 worker 实例安全（FOR UPDATE SKIP LOCKED）。
//! embedding 模型变更 → 文档标记 stale → 仅从 kb_chunks 补跑 embedding 段
//!（复用 chunk，不重新解析；这也是三期 KG 抽取补跑的同一入口形态）。

use sea_orm::{ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, Statement};
use std::sync::Arc;

use crate::shared::config::loader::AppConfig;
use crate::shared::kb::chunker::{chunk_markdown, Chunk, ChunkerConfig};
use crate::shared::kb::embedding::{resolve_provider, EmbeddingProvider};
use crate::shared::kb::parser::{ParserRegistry, RawDocument};
use crate::shared::models::base;
use crate::shared::models::kb::kb_chunk;
use crate::shared::models::kb::kb_document;

/// ingest 中间态超时阈值（秒）——超过视为 worker 崩溃遗留，重置回 uploaded
const STALE_THRESHOLD_SECS: i64 = 1800;

// ════════════════════════════════════════════════════════════════
// 崩溃恢复
// ════════════════════════════════════════════════════════════════

/// 启动时把长时间停在中间态（parsing/chunking/embedding）的文档重置回 uploaded。
pub async fn reset_stale_kb(db: &DatabaseConnection) -> anyhow::Result<u64> {
    let threshold = base::now_millis() - STALE_THRESHOLD_SECS * 1000;
    let result = kb_document::Entity::update_many()
        .col_expr(
            kb_document::Column::Status,
            sea_orm::sea_query::Expr::value(kb_document::status::UPLOADED),
        )
        .filter(
            Condition::all()
                .add(kb_document::Column::Status.is_in([
                    kb_document::status::PARSING,
                    kb_document::status::CHUNKING,
                    kb_document::status::EMBEDDING,
                ]))
                .add(kb_document::Column::UpdatedAt.lt(threshold))
                .add(kb_document::Column::DeletedAt.is_null()),
        )
        .exec(db)
        .await?;
    Ok(result.rows_affected)
}

// ════════════════════════════════════════════════════════════════
// claim（原子，多 worker 安全）
// ════════════════════════════════════════════════════════════════

/// 原子 claim 一条待处理文档（uploaded 或 failed→重试 或 stale 待重建）。
///
/// claim 即置 parsing（新跑）——stale 补跑文档在 execute 内另行处理：
/// 为简单与可恢复性统一，stale 重建也走完整 claim，但 rebuild=1 分支跳过解析/切片。
/// 这里用一行 SQL 完成"找一条 + 置 parsing + 记 rebuild 标记"：
/// stale 文档 claim 时直接保留 chunks（execute 按 chunk_count > 0 判断复用）。
pub async fn claim_pending_document(
    db: &DatabaseConnection,
) -> anyhow::Result<Option<kb_document::Model>> {
    let now = base::now_millis();
    // 优先：新上传/重试（uploaded） > stale 重建
    let sql = r#"
        UPDATE kb_documents
        SET status = 'parsing', updated_at = $1, error = NULL
        WHERE id = (
            SELECT id FROM kb_documents
            WHERE deleted_at IS NULL
              AND (
                    status = 'uploaded'
                    OR (stale = true AND status = 'ready')
                  )
            ORDER BY CASE WHEN status = 'uploaded' THEN 0 ELSE 1 END, created_at ASC
            LIMIT 1 FOR UPDATE SKIP LOCKED
        )
        RETURNING *
    "#;
    let stmt = Statement::from_sql_and_values(db.get_database_backend(), sql, [now.into()]);
    let result = db.query_one_raw(stmt).await?;
    match result {
        Some(row) => {
            let model: kb_document::Model =
                sea_orm::FromQueryResult::from_query_result(&row, "")?;
            Ok(Some(model))
        }
        None => Ok(None),
    }
}

/// 标记失败（failed + error），保留状态可被 retry API 置回 uploaded。
async fn mark_failed(db: &DatabaseConnection, doc_id: i64, err: &str) {
    let now = base::now_millis();
    let msg = if err.chars().count() > 2000 {
        err.chars().take(2000).collect()
    } else {
        err.to_string()
    };
    if let Err(e) = kb_document::Entity::update_many()
        .col_expr(kb_document::Column::Status, sea_orm::sea_query::Expr::value(kb_document::status::FAILED))
        .col_expr(kb_document::Column::Error, sea_orm::sea_query::Expr::value(msg.clone()))
        .col_expr(kb_document::Column::UpdatedAt, sea_orm::sea_query::Expr::value(now))
        .filter(kb_document::Column::Id.eq(doc_id))
        .exec(db)
        .await
    {
        tracing::error!(document_id = doc_id, error = %e, "标记文档 failed 失败");
    }
    tracing::error!(document_id = doc_id, error = %msg, "kb 文档 ingestion 失败");
}

async fn set_status(db: &DatabaseConnection, doc_id: i64, status: &str) -> anyhow::Result<()> {
    let now = base::now_millis();
    kb_document::Entity::update_many()
        .col_expr(kb_document::Column::Status, sea_orm::sea_query::Expr::value(status))
        .col_expr(kb_document::Column::UpdatedAt, sea_orm::sea_query::Expr::value(now))
        .filter(kb_document::Column::Id.eq(doc_id))
        .exec(db)
        .await?;
    Ok(())
}

// ════════════════════════════════════════════════════════════════
// 流水线执行
// ════════════════════════════════════════════════════════════════

/// 处理一条已 claim 的文档。失败短路置 failed，不重试本条（由 retry API 复跑）。
pub async fn process_document(cfg: &AppConfig, db: &DatabaseConnection, doc: kb_document::Model) {
    let result = process_document_inner(cfg, db, &doc).await;
    if let Err(e) = result {
        let msg = format!("{e:#}");
        mark_failed(db, doc.id, &msg).await;
    }
}

async fn process_document_inner(
    cfg: &AppConfig,
    db: &DatabaseConnection,
    doc: &kb_document::Model,
) -> anyhow::Result<()> {
    let kb_cfg = cfg
        .kb
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("[kb] 配置段缺失，worker 无法处理知识库文档"))?;
    // embedding 模型解析（ADR-064 修订）：知识库绑定模型库模型优先，回退 [kb] 内联配置
    let kb_row = crate::shared::models::kb::kb::Entity::find_by_id(doc.kb_id)
        .filter(crate::shared::models::kb::kb::Column::DeletedAt.is_null())
        .one(db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("知识库 {} 不存在或已删除", doc.kb_id))?;
    let provider = resolve_provider(
        db,
        kb_row.embedding_model_id,
        kb_cfg,
        cfg.llm.as_ref().and_then(|k| k.private_key_pem.as_deref()),
    )
    .await?;

    // ── stale 重建：chunks 已存在，直接补跑 embedding 段 ──
    let reuse = doc.stale && doc.status == kb_document::status::PARSING && doc.chunk_count > 0;
    let chunks: Vec<Chunk> = if reuse {
        let existing = kb_chunk::Entity::find()
            .filter(kb_chunk::Column::DocumentId.eq(doc.id))
            .filter(kb_chunk::Column::DeletedAt.is_null())
            .all(db)
            .await?;
        existing
            .into_iter()
            .map(|c| Chunk {
                seq: c.seq,
                content: c.content,
                heading_path: c.heading_path,
                char_start: c.char_start as usize,
                char_end: c.char_end as usize,
            })
            .collect()
    } else {
        // ── 解析 ──
        set_status(db, doc.id, kb_document::status::PARSING).await?;
        let registry = ParserRegistry::with_defaults();
        let md = registry
            .parse(RawDocument {
                file_name: format!("{}.md", doc.title),
                content: doc.content.clone(),
            })
            .await?;

        // ── 切片：旧 chunk 软删（重跑场景）→ 全新插入 ──
        set_status(db, doc.id, kb_document::status::CHUNKING).await?;
        let now = base::now_millis();
        kb_chunk::Entity::update_many()
            .col_expr(kb_chunk::Column::DeletedAt, sea_orm::sea_query::Expr::value(now))
            .filter(kb_chunk::Column::DocumentId.eq(doc.id))
            .filter(kb_chunk::Column::DeletedAt.is_null())
            .exec(db)
            .await?;
        let chunk_cfg = ChunkerConfig {
            max_chars: kb_cfg.chunk_max_chars,
            overlap_chars: kb_cfg.chunk_overlap_chars,
            ..ChunkerConfig::default()
        };
        chunk_markdown(&md, &chunk_cfg)
    };

    // 新切片入库（不含 embedding，由下方 embed 段回写）
    insert_chunks(db, doc.tenant_id, doc.kb_id, doc.id, &chunks).await?;

    // ── 向量化 ──
    set_status(db, doc.id, kb_document::status::EMBEDDING).await?;
    embed_chunks(db, provider.clone(), kb_row.embedding_dim, doc.id, &chunks).await?;

    // ── 完成 ──
    let now = base::now_millis();
    kb_document::Entity::update_many()
        .col_expr(kb_document::Column::Status, sea_orm::sea_query::Expr::value(kb_document::status::READY))
        .col_expr(
            kb_document::Column::EmbeddingModel,
            sea_orm::sea_query::Expr::value(provider.model().to_string()),
        )
        .col_expr(
            kb_document::Column::EmbeddingDim,
            sea_orm::sea_query::Expr::value(provider.dim() as i32),
        )
        .col_expr(
            kb_document::Column::ChunkCount,
            sea_orm::sea_query::Expr::value(chunks.len() as i32),
        )
        .col_expr(kb_document::Column::Stale, sea_orm::sea_query::Expr::value(false))
        .col_expr(kb_document::Column::Error, sea_orm::sea_query::Expr::value::<Option<String>>(None))
        .col_expr(kb_document::Column::UpdatedAt, sea_orm::sea_query::Expr::value(now))
        .filter(kb_document::Column::Id.eq(doc.id))
        .exec(db)
        .await?;
    tracing::info!(
        document_id = doc.id,
        chunk_count = chunks.len(),
        model = provider.model(),
        "kb 文档 ingestion 完成"
    );

    // ── KG 抽取段（ADR-067，增强不依赖）：文档已 ready，抽取失败仅 warn 不回滚 ──
    if kb_row.kg_enabled {
        match crate::shared::kb::kg::from_config(kb_cfg) {
            Some(extractor) => {
                // 只抽未建图的 chunk（增量/重跑不重复付费）
                let pending: Vec<Chunk> = pending_kg_chunks(db, doc.id, &chunks).await?;
                if !pending.is_empty() {
                    match crate::shared::kb::pipeline::extract_kg(
                        db,
                        &extractor,
                        provider.clone(),
                        kb_cfg,
                        doc.tenant_id,
                        doc.kb_id,
                        doc.id,
                        &pending,
                    )
                    .await
                    {
                        Ok((entities, relations)) => tracing::info!(
                            document_id = doc.id,
                            entities,
                            relations,
                            model = %extractor.model,
                            "kb 文档 KG 抽取完成"
                        ),
                        Err(e) => tracing::warn!(
                            document_id = doc.id,
                            error = %e,
                            "KG 抽取失败：文档已 ready，仅图增强缺失（可重跑补抽）"
                        ),
                    }
                }
            }
            None => tracing::warn!(
                kb_id = doc.kb_id,
                "kb.kg_enabled=true 但 [kb] kg 模型未配置，跳过 KG 抽取"
            ),
        }
    }
    Ok(())
}

/// 过滤出尚未建图的 chunk（kb_chunk_entities 无映射，ADR-067 抽取缓存语义）。
async fn pending_kg_chunks(
    db: &DatabaseConnection,
    document_id: i64,
    chunks: &[Chunk],
) -> anyhow::Result<Vec<Chunk>> {
    let rows = kb_chunk::Entity::find()
        .filter(kb_chunk::Column::DocumentId.eq(document_id))
        .filter(kb_chunk::Column::DeletedAt.is_null())
        .all(db)
        .await?;
    let mut mapped: std::collections::HashSet<i64> = std::collections::HashSet::new();
    if !rows.is_empty() {
        let ids: Vec<i64> = rows.iter().map(|c| c.id).collect();
        use sea_orm::Statement;
        let sql = "SELECT chunk_id FROM kb_chunk_entities
                   WHERE deleted_at IS NULL AND chunk_id = ANY($1)";
        let stmt = Statement::from_sql_and_values(db.get_database_backend(), sql, [ids.into()]);
        for row in db.query_all_raw(stmt).await? {
            let cid: i64 = row.try_get_by("chunk_id")?;
            mapped.insert(cid);
        }
    }
    let mut id_by_seq = std::collections::HashMap::new();
    for c in &rows {
        id_by_seq.insert(c.seq, c.id);
    }
    Ok(chunks
        .iter()
        .filter(|c| match id_by_seq.get(&c.seq) {
            Some(id) => !mapped.contains(id),
            None => true,
        })
        .cloned()
        .collect())
}

/// 把新切片批量插入 kb_chunks（不含 embedding，由 embed 段回写）。
///
/// 存储段已下沉 `shared::kb::pipeline`（ADR-065：kbval 验证模块与 worker
/// 共用同一写入路径），本函数保留转发以维持 worker 内部调用点不变。
pub async fn insert_chunks(
    db: &DatabaseConnection,
    tenant_id: i64,
    kb_id: i64,
    document_id: i64,
    chunks: &[Chunk],
) -> anyhow::Result<()> {
    crate::shared::kb::pipeline::insert_chunks(db, tenant_id, kb_id, document_id, chunks).await
}

/// 向量化一批 chunk 并回写 kb_chunks.embedding（转发 shared::kb::pipeline，见上）。
pub async fn embed_chunks(
    db: &DatabaseConnection,
    provider: Arc<dyn EmbeddingProvider>,
    kb_dim: i32,
    document_id: i64,
    chunks: &[Chunk],
) -> anyhow::Result<()> {
    crate::shared::kb::pipeline::embed_chunks(db, provider, kb_dim, document_id, chunks).await
}
