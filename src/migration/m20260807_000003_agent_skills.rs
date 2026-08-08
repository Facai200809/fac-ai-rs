//! 增量迁移：`agent_skills` 建表（多租户技能元数据，plan 08 步骤 7）。
//!
//! 对应契约：spec/database-contract.md（agent_skills）、spec/migration-contract.md（m20260807_000003）。
//! 表结构：entity_base_with_tenant 四固定字段 + 技能元数据字段；
//! 唯一约束用部分唯一索引（`WHERE deleted_at IS NULL`），软删除后可重建同名技能。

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
                    .table(Alias::new("agent_skills"))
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
                        ColumnDef::new(Alias::new("base_dir"))
                            .string_len(512)
                            .not_null(),
                    )
                    .col(ColumnDef::new(Alias::new("source")).string_len(16).not_null())
                    .col(ColumnDef::new(Alias::new("trust_level")).string_len(16).not_null())
                    .col(ColumnDef::new(Alias::new("version")).string_len(32).not_null())
                    .col(ColumnDef::new(Alias::new("author")).string_len(128).not_null())
                    .col(ColumnDef::new(Alias::new("enabled")).boolean().not_null())
                    .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_agent_skills_tenant_enabled")
                    .table(Alias::new("agent_skills"))
                    .col(Alias::new("tenant_id"))
                    .col(Alias::new("enabled"))
                    .to_owned(),
            )
            .await?;
        // 部分唯一索引：软删除行（deleted_at 非空）不参与，允许重建同名技能
        // （sea-query 的 Index builder 无 condition 方法，用原生 SQL 表达）
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE UNIQUE INDEX uk_agent_skills_tenant_name \
                 ON agent_skills (tenant_id, name) WHERE deleted_at IS NULL",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new("agent_skills")).to_owned())
            .await?;
        Ok(())
    }
}
