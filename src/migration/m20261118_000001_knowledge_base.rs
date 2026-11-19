//! 增量迁移：知识库一期表（ADR-064）。
//!
//! - `CREATE EXTENSION IF NOT EXISTS vector`（部署约束：目标 PG 需允许安装 pgvector
//!   扩展，自建 Docker 镜像已内置；托管 PG 需确认，失败即在此报错提示）
//! - 建 4 表：kb / kb_documents / kb_chunks / agent_kb_bindings
//!   （字段对齐 `entity_base_with_tenant!`：id BIGINT PK、tenant_id BIGINT、
//!   created_at/updated_at BIGINT、deleted_at BIGINT NULL）
//! - kb_chunks.embedding 为 pgvector `vector(1024)`（HNSW 索引要求固定维度），建 HNSW cosine 索引

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

const KB: &str = "kb";
const KB_DOCUMENTS: &str = "kb_documents";
const KB_CHUNKS: &str = "kb_chunks";
const AGENT_KB_BINDINGS: &str = "agent_kb_bindings";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // pgvector 扩展（ADR-064 决策 1：一套 PG 承载向量）
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE EXTENSION IF NOT EXISTS vector",
            )
            .await?;

        manager.create_table(create_kb()).await?;
        manager.create_table(create_kb_documents()).await?;
        manager.create_table(create_kb_chunks()).await?;
        manager.create_table(create_agent_kb_bindings()).await?;

        // 普通索引
        for (name, table, cols) in [
            ("idx_kb_documents_kb", KB_DOCUMENTS, vec!["kb_id"]),
            ("idx_kb_chunks_doc", KB_CHUNKS, vec!["document_id"]),
            ("idx_kb_chunks_kb", KB_CHUNKS, vec!["kb_id"]),
            (
                "idx_agent_kb_bindings_agent",
                AGENT_KB_BINDINGS,
                vec!["agent_id", "kb_id"],
            ),
        ] {
            let mut idx = Index::create().to_owned();
            idx.name(name).table(Alias::new(table));
            for c in cols {
                idx.col(Alias::new(c));
            }
            manager.create_index(idx).await?;
        }

        // HNSW 向量索引（raw SQL：sea-query 暂无 HNSW 构建 DSL）
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE INDEX IF NOT EXISTS idx_kb_chunks_hnsw ON kb_chunks USING hnsw (embedding vector_cosine_ops)",
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 索引随表删除；不 DROP EXTENSION（可能被其他对象使用）
        for table in [AGENT_KB_BINDINGS, KB_CHUNKS, KB_DOCUMENTS, KB] {
            manager
                .drop_table(Table::drop().table(Alias::new(table)).to_owned())
                .await?;
        }
        Ok(())
    }
}

/// tenant 表四固定字段 + 业务字段的公共列。
fn base_cols(t: &mut TableCreateStatement) {
    t.col(
        ColumnDef::new(Alias::new("id"))
            .big_integer()
            .not_null()
            .primary_key(),
    )
    .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
    .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
    .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
    .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null());
}

fn create_kb() -> TableCreateStatement {
    let mut t = Table::create()
        .table(Alias::new(KB))
        .col(ColumnDef::new(Alias::new("name")).string_len(255).not_null())
        .col(ColumnDef::new(Alias::new("description")).text().null())
        .to_owned();
    base_cols(&mut t);
    t
}

fn create_kb_documents() -> TableCreateStatement {
    let mut t = Table::create()
        .table(Alias::new(KB_DOCUMENTS))
        .col(ColumnDef::new(Alias::new("kb_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("title")).string_len(512).not_null())
        .col(ColumnDef::new(Alias::new("content")).text().not_null())
        .col(ColumnDef::new(Alias::new("status")).string_len(32).not_null())
        .col(ColumnDef::new(Alias::new("error")).text().null())
        .col(ColumnDef::new(Alias::new("embedding_model")).string_len(128).null())
        .col(ColumnDef::new(Alias::new("embedding_dim")).integer().null())
        .col(
            ColumnDef::new(Alias::new("chunk_count"))
                .integer()
                .not_null()
                .default(0),
        )
        .col(
            ColumnDef::new(Alias::new("stale"))
                .boolean()
                .not_null()
                .default(false),
        )
        .to_owned();
    base_cols(&mut t);
    t
}

fn create_kb_chunks() -> TableCreateStatement {
    let mut t = Table::create()
        .table(Alias::new(KB_CHUNKS))
        .col(ColumnDef::new(Alias::new("kb_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("document_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("seq")).integer().not_null())
        .col(ColumnDef::new(Alias::new("content")).text().not_null())
        .col(
            ColumnDef::new(Alias::new("heading_path"))
                .array(ColumnType::String(StringLen::None))
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("char_start")).integer().not_null().default(0))
        .col(ColumnDef::new(Alias::new("char_end")).integer().not_null().default(0))
        // 维度约束：HNSW 索引要求列带固定维度；一期部署口径 1024（bge-m3），
        // 换模型改维度需同步修改本列并重建索引（ADR-064 负面后果已登记）。
        .col(ColumnDef::new(Alias::new("embedding")).vector(Some(1024)).null())
        .to_owned();
    base_cols(&mut t);
    t
}

fn create_agent_kb_bindings() -> TableCreateStatement {
    let mut t = Table::create()
        .table(Alias::new(AGENT_KB_BINDINGS))
        .col(ColumnDef::new(Alias::new("agent_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("kb_id")).big_integer().not_null())
        .col(
            ColumnDef::new(Alias::new("enabled"))
                .boolean()
                .not_null()
                .default(true),
        )
        .to_owned();
    base_cols(&mut t);
    t
}
