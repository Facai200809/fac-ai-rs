//! 增量迁移：知识库 embedding 模型纳入平台模型库统一纳管（ADR-064 修订 2026-11-19）。
//!
//! - `kb` 表加 `embedding_model_id BIGINT NULL`：知识库绑定模型库（llm_models）中的
//!   embedding 模型；NULL = 回退 `[kb]` 配置段的内联 provider（本地 Ollama 等场景）。
//! - `llm_models` 表加 `embedding_dim INT NULL`：embedding 模型的向量维度标注
//!   （仅 embedding 用途模型需要；一期要求 = 1024，与 kb_chunks.embedding 列维度一致）。

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE kb ADD COLUMN IF NOT EXISTS embedding_model_id BIGINT NULL",
            )
            .await?;
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE llm_models ADD COLUMN IF NOT EXISTS embedding_dim INT NULL",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("ALTER TABLE kb DROP COLUMN IF EXISTS embedding_model_id")
            .await?;
        manager
            .get_connection()
            .execute_unprepared("ALTER TABLE llm_models DROP COLUMN IF EXISTS embedding_dim")
            .await?;
        Ok(())
    }
}
