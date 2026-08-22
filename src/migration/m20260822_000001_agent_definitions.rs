//! 增量迁移：agent 定义模型落库（ADR-031，plan 22 步骤 1）。
//!
//! 建表：`agent_defs` / `agent_skill_bindings` / `agent_mcp_bindings`；
//! 加列：`agent_skills`/`agent_mcp_servers` 补 `owner_user_id`/`visibility`，
//! `chat_conversations` 补可空 `agent_id`。
//! 对应契约：spec/database-contract.md（agent_defs / agent_skill_bindings /
//! agent_mcp_bindings / agent_skills / agent_mcp_servers / chat_conversations）、
//! spec/migration-contract.md（m20260822_000001）。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

async fn create_agent_defs(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Alias::new("agent_defs"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .primary_key(),
                )
                .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("owner_user_id")).big_integer().not_null().default(0))
                .col(ColumnDef::new(Alias::new("name")).string_len(128).not_null())
                .col(ColumnDef::new(Alias::new("description")).text().not_null())
                .col(ColumnDef::new(Alias::new("system_prompt")).text().not_null())
                .col(ColumnDef::new(Alias::new("model")).string_len(128).not_null())
                .col(ColumnDef::new(Alias::new("max_turns")).integer().not_null().default(0))
                .col(ColumnDef::new(Alias::new("max_cost_usd")).double().not_null().default(0.0))
                .col(ColumnDef::new(Alias::new("enabled")).boolean().not_null().default(true))
                .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
                .to_owned(),
        )
        .await?;
    // 索引：(tenant_id, owner_user_id, enabled) 便于租户 + 个人维度的资源检索
    manager
        .create_index(
            Index::create()
                .name("idx_agent_defs_owner")
                .table(Alias::new("agent_defs"))
                .col(Alias::new("tenant_id"))
                .col(Alias::new("owner_user_id"))
                .to_owned(),
        )
        .await?;
    // 部分唯一索引：同租户 + 同 owner 同名 agent 唯一（软删除行不参与，允许重建）
    manager
        .get_connection()
        .execute_unprepared(
            "CREATE UNIQUE INDEX uk_agent_defs_name \
             ON agent_defs (tenant_id, owner_user_id, name) WHERE deleted_at IS NULL",
        )
        .await?;
    Ok(())
}

async fn create_agent_skill_bindings(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Alias::new("agent_skill_bindings"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .primary_key(),
                )
                .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("agent_id")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("skill_id")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
                .to_owned(),
        )
        .await?;
    manager
        .create_index(
            Index::create()
                .name("idx_agent_skill_bindings_agent")
                .table(Alias::new("agent_skill_bindings"))
                .col(Alias::new("agent_id"))
                .to_owned(),
        )
        .await?;
    // 部分唯一索引：同一 agent 不重复绑定同一 skill（软删除行不参与）
    manager
        .get_connection()
        .execute_unprepared(
            "CREATE UNIQUE INDEX uk_agent_skill_bindings \
             ON agent_skill_bindings (agent_id, skill_id) WHERE deleted_at IS NULL",
        )
        .await?;
    Ok(())
}

async fn create_agent_mcp_bindings(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Alias::new("agent_mcp_bindings"))
                .col(
                    ColumnDef::new(Alias::new("id"))
                        .big_integer()
                        .not_null()
                        .primary_key(),
                )
                .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("agent_id")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("mcp_server_id")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
                .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
                .to_owned(),
        )
        .await?;
    manager
        .create_index(
            Index::create()
                .name("idx_agent_mcp_bindings_agent")
                .table(Alias::new("agent_mcp_bindings"))
                .col(Alias::new("agent_id"))
                .to_owned(),
        )
        .await?;
    // 部分唯一索引：同一 agent 不重复绑定同一 mcp server（软删除行不参与）
    manager
        .get_connection()
        .execute_unprepared(
            "CREATE UNIQUE INDEX uk_agent_mcp_bindings \
             ON agent_mcp_bindings (agent_id, mcp_server_id) WHERE deleted_at IS NULL",
        )
        .await?;
    Ok(())
}

async fn alter_agent_skills(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .alter_table(
            Table::alter()
                .table(Alias::new("agent_skills"))
                .add_column(
                    ColumnDef::new(Alias::new("owner_user_id"))
                        .big_integer()
                        .not_null()
                        .default(0),
                )
                .add_column(
                    ColumnDef::new(Alias::new("visibility"))
                        .string_len(16)
                        .not_null()
                        .default("tenant"),
                )
                .to_owned(),
        )
        .await?;
    Ok(())
}

async fn alter_agent_mcp_servers(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .alter_table(
            Table::alter()
                .table(Alias::new("agent_mcp_servers"))
                .add_column(
                    ColumnDef::new(Alias::new("owner_user_id"))
                        .big_integer()
                        .not_null()
                        .default(0),
                )
                .add_column(
                    ColumnDef::new(Alias::new("visibility"))
                        .string_len(16)
                        .not_null()
                        .default("tenant"),
                )
                .to_owned(),
        )
        .await?;
    Ok(())
}

async fn alter_chat_conversations(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .alter_table(
            Table::alter()
                .table(Alias::new("chat_conversations"))
                .add_column(ColumnDef::new(Alias::new("agent_id")).big_integer().null())
                .to_owned(),
        )
        .await?;
    manager
        .create_index(
            Index::create()
                .name("idx_chat_conversations_agent")
                .table(Alias::new("chat_conversations"))
                .col(Alias::new("agent_id"))
                .to_owned(),
        )
        .await?;
    Ok(())
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        create_agent_defs(manager).await?;
        create_agent_skill_bindings(manager).await?;
        create_agent_mcp_bindings(manager).await?;
        alter_agent_skills(manager).await?;
        alter_agent_mcp_servers(manager).await?;
        alter_chat_conversations(manager).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new("agent_mcp_bindings")).to_owned())
            .await?;
        manager
            .drop_table(Table::drop().table(Alias::new("agent_skill_bindings")).to_owned())
            .await?;
        manager
            .drop_table(Table::drop().table(Alias::new("agent_defs")).to_owned())
            .await?;
        Ok(())
    }
}