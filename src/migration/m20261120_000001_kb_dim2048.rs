//! 增量迁移：embedding 维度扩展到 2048（智谱 Embedding-3 等，ADR-064 修订 2026-11-20）。
//!
//! - `kb` 表加 `embedding_dim INT NOT NULL DEFAULT 1024`：知识库级向量维度
//!   （绑定模型库 embedding 模型时取模型标注维度；一期支持 {1024, 2048}）。
//! - `kb_chunks` 表加 `embedding_2048 vector(2048) NULL` + HNSW cosine 索引：
//!   与既有 `embedding vector(1024)` 并列；写入/检索按 `kb.embedding_dim` 选列
//!   （pgvector HNSW 要求固定维度，无法单列多维度共存）。

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE kb ADD COLUMN IF NOT EXISTS embedding_dim INT NOT NULL DEFAULT 1024",
            )
            .await?;
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE kb_chunks ADD COLUMN IF NOT EXISTS embedding_2048 vector(2048) NULL",
            )
            .await?;
        manager
            .get_connection()
            .execute_unprepared(
                // pgvector HNSW 原生 vector 索引上限 2000 维；2048 维用 halfvec
                // 表达式索引（pgvector ≥ 0.7，半精度， cosine 语义不变）
                "CREATE INDEX IF NOT EXISTS idx_kb_chunks_hnsw_2048 ON kb_chunks USING hnsw ((embedding_2048::halfvec(2048)) halfvec_cosine_ops)",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("DROP INDEX IF EXISTS idx_kb_chunks_hnsw_2048")
            .await?;
        manager
            .get_connection()
            .execute_unprepared("ALTER TABLE kb_chunks DROP COLUMN IF EXISTS embedding_2048")
            .await?;
        manager
            .get_connection()
            .execute_unprepared("ALTER TABLE kb DROP COLUMN IF EXISTS embedding_dim")
            .await?;
        Ok(())
    }
}
