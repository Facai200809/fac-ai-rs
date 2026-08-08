//! 增量迁移：`agent_mcp_servers` 建表（多租户 MCP server 元数据，plan 09 步骤 2）。
//!
//! 对应契约：spec/database-contract.md（agent_mcp_servers）、
//! spec/migration-contract.md（m20260807_000004）。
//! 表结构：entity_base_with_tenant 四固定字段 + MCP server 元数据字段；
//! 唯一约束用部分唯一索引（`WHERE deleted_at IS NULL`），软删除后可重建同名 server。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("agent_mcp_servers"))
                    .col(
                        ColumnDef::new(Alias::new("id"))
                            .big_integer()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("name")).string_len(64).not_null())
                    .col(ColumnDef::new(Alias::new("description")).text().not_null())
                    .col(
                        ColumnDef::new(Alias::new("endpoint"))
                            .string_len(512)
                            .not_null(),
                    )
                    .col(ColumnDef::new(Alias::new("transport")).string_len(16).not_null())
                    .col(ColumnDef::new(Alias::new("auth_type")).string_len(16).not_null())
                    .col(ColumnDef::new(Alias::new("auth_secret")).string_len(512).null())
                    .col(ColumnDef::new(Alias::new("enabled")).boolean().not_null())
                    .col(ColumnDef::new(Alias::new("status")).string_len(16).not_null())
                    .col(ColumnDef::new(Alias::new("last_error")).text().null())
                    .col(ColumnDef::new(Alias::new("last_synced_at")).big_integer().null())
                    .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_agent_mcp_servers_tenant_enabled")
                    .table(Alias::new("agent_mcp_servers"))
                    .col(Alias::new("tenant_id"))
                    .col(Alias::new("enabled"))
                    .to_owned(),
            )
            .await?;
        // 部分唯一索引：软删除行（deleted_at 非空）不参与，允许重建同名 server
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE UNIQUE INDEX uk_agent_mcp_servers_tenant_name \
                 ON agent_mcp_servers (tenant_id, name) WHERE deleted_at IS NULL",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new("agent_mcp_servers")).to_owned())
            .await?;
        Ok(())
    }
}
