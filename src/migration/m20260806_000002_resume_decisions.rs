//! 增量迁移：`agent_resume_decisions` 建表。
//!
//! 演进重构方案（docs/plans/04-agent-runtime-evolution/）步骤 5：
//! 挂起恢复决策表，供 HITL 恢复流程（resume）消费。
//! 对应契约：spec/database-contract.md §5、spec/migration-contract.md §4（m20260806_000002）。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(create_resume_decisions())
            .await?;
        // 索引：按 conversation 查询
        manager
            .create_index(
                Index::create()
                    .name("idx_resume_dec_conv")
                    .table(Alias::new("agent_resume_decisions"))
                    .col(Alias::new("conversation_id"))
                    .to_owned(),
            )
            .await?;
        // 复合索引：同 conversation 内按 tool_use_id 幂等去重
        manager
            .create_index(
                Index::create()
                    .name("idx_resume_dec_conv_tool")
                    .table(Alias::new("agent_resume_decisions"))
                    .col(Alias::new("conversation_id"))
                    .col(Alias::new("tool_use_id"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new("agent_resume_decisions")).to_owned())
            .await?;
        Ok(())
    }
}

/// 创建 agent_resume_decisions 表（entity_base_with_tenant 四固定字段 + 业务字段）
fn create_resume_decisions() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("agent_resume_decisions"))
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
        .col(
            ColumnDef::new(Alias::new("tool_use_id"))
                .string_len(128)
                .not_null(),
        )
        .col(
            ColumnDef::new(Alias::new("action"))
                .string_len(16)
                .not_null(),
        )
        .col(
            ColumnDef::new(Alias::new("mode"))
                .string_len(32)
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("value")).json_binary().null())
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
