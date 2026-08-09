//! 增量迁移：`agent_artifact_rules` 建表（产物拦截规则，plan 10）。
//!
//! 对应契约：spec/database-contract.md（agent_artifact_rules）、spec/migration-contract.md。
//! 表结构：entity_base_with_tenant 四固定字段 + 规则匹配字段；
//! 索引：tenant_id + enabled 复合索引（agent 启动时按 tenant 查启用的规则）。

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
                    .table(Alias::new("agent_artifact_rules"))
                    .col(
                        ColumnDef::new(Alias::new("id"))
                            .big_integer()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
                    .col(
                        ColumnDef::new(Alias::new("match_tool_name"))
                            .string_len(100)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("match_args"))
                            .json_binary()
                            .not_null()
                            .default(serde_json::json!({})),
                    )
                    .col(
                        ColumnDef::new(Alias::new("event_prefix"))
                            .string_len(200)
                            .not_null(),
                    )
                    .col(ColumnDef::new(Alias::new("stream_field")).string_len(100).null())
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
                    .name("idx_agent_artifact_rules_tenant_enabled")
                    .table(Alias::new("agent_artifact_rules"))
                    .col(Alias::new("tenant_id"))
                    .col(Alias::new("enabled"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new("agent_artifact_rules")).to_owned())
            .await?;
        Ok(())
    }
}
