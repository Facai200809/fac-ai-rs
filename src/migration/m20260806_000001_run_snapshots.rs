//! 增量迁移：`agent_run_snapshots` 建表。
//!
//! 演进重构方案（docs/plans/04-agent-runtime-evolution/）步骤 1：
//! run 快照表是事务性 checkpoint 的落盘点，每 conversation 一份最新 run 快照。
//! 对应契约：spec/database-contract.md §5、spec/migration-contract.md §4（m20260806_000001）。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(create_run_snapshots())
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_run_snap_conv")
                    .table(Alias::new("agent_run_snapshots"))
                    .col(Alias::new("conversation_id"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new("agent_run_snapshots")).to_owned())
            .await?;
        Ok(())
    }
}

/// 创建 agent_run_snapshots 表（entity_base_with_tenant 四固定字段 + 业务字段）
fn create_run_snapshots() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("agent_run_snapshots"))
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
            ColumnDef::new(Alias::new("status"))
                .string_len(32)
                .not_null()
                .default("running"),
        )
        .col(ColumnDef::new(Alias::new("turn")).integer().not_null())
        .col(ColumnDef::new(Alias::new("cost_usd")).double().not_null())
        .col(ColumnDef::new(Alias::new("state")).json_binary().null())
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
