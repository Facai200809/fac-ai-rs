//! 增量迁移：`chat_compaction_summaries` 建表。
//!
//! 上下文摘要压缩持久化（ADR-052，docs/plans/52-compaction-summary-persistence/ 步骤 01）：
//! 记录压缩产物与压缩点坐标 (batch, turn)，支持多次压缩留档、重建取最后一条摘要，
//! 并把压缩点作为重建分水岭（只拉摘要点之后的完整轮次）。
//! 对应契约：spec/database-contract.md §5（chat_compaction_summaries）。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(create_compaction_summaries())
            .await?;
        // conversation 维度索引
        manager
            .create_index(
                Index::create()
                    .name("idx_compaction_summaries_conv")
                    .table(Alias::new("chat_compaction_summaries"))
                    .col(Alias::new("conversation_id"))
                    .to_owned(),
            )
            .await?;
        // 压缩点唯一索引：同 (conversation, batch, turn) 幂等防重
        manager
            .create_index(
                Index::create()
                    .name("uq_compaction_summaries_conv_turn")
                    .unique()
                    .table(Alias::new("chat_compaction_summaries"))
                    .col(Alias::new("conversation_id"))
                    .col(Alias::new("batch"))
                    .col(Alias::new("turn"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new("chat_compaction_summaries")).to_owned())
            .await?;
        Ok(())
    }
}

/// 创建 chat_compaction_summaries 表（entity_base_with_tenant 四固定字段 + 业务字段）
fn create_compaction_summaries() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("chat_compaction_summaries"))
        .col(
            ColumnDef::new(Alias::new("id"))
                .big_integer()
                .not_null()
                .primary_key(),
        )
        .col(
            ColumnDef::new(Alias::new("tenant_id"))
                .big_integer()
                .not_null(),
        )
        .col(
            ColumnDef::new(Alias::new("conversation_id"))
                .big_integer()
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("batch")).integer().not_null())
        .col(ColumnDef::new(Alias::new("turn")).integer().not_null())
        .col(ColumnDef::new(Alias::new("summary")).string().not_null())
        .col(
            ColumnDef::new(Alias::new("created_at"))
                .big_integer()
                .not_null(),
        )
        .col(
            ColumnDef::new(Alias::new("updated_at"))
                .big_integer()
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
        .to_owned()
}