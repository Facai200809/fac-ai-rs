//! LLM 资源数据库化迁移（plan 24 步骤 4，ADR-033）
//!
//! - 新建 `llm_providers` / `llm_models` 两表，表结构与 `shared/models/llm.rs` Entity 严格对齐
//!   （Base 五列 `id/tenant_id/created_at/updated_at/deleted_at` + 业务列）。
//! - `llm_providers.api_key_ciphertext` 用 `text` 存 base64 密文，绝不落明文。
//! - `llm_models.provider_id → llm_providers.id` 外键，保证模型不悬挂于已删除提供方。
//! - 存量 `agent_defs.model` / `chat_conversations.model`（字符串）改为 `model_id`（bigint）。
//!   用户已确认「存量可重建，直接丢弃」：旧字符串值不回填映射，列改型落地即为空列。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, ColumnDef, ForeignKey, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 1. 建 llm_providers 表
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("llm_providers"))
                    .col(ColumnDef::new(Alias::new("id")).big_integer().not_null().primary_key())
                    .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("deleted_at")).big_integer())
                    .col(ColumnDef::new(Alias::new("name")).string().not_null())
                    .col(ColumnDef::new(Alias::new("base_url")).string().not_null())
                    .col(ColumnDef::new(Alias::new("provider")).string().not_null())
                    .col(ColumnDef::new(Alias::new("api_key_ciphertext")).text().not_null())
                    .to_owned(),
            )
            .await?;

        // 2. 建 llm_models 表（provider_id 外键 → llm_providers.id）
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("llm_models"))
                    .col(ColumnDef::new(Alias::new("id")).big_integer().not_null().primary_key())
                    .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("deleted_at")).big_integer())
                    .col(ColumnDef::new(Alias::new("model_name")).string().not_null())
                    .col(ColumnDef::new(Alias::new("provider_id")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("is_default")).boolean().not_null().default(false))
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_llm_models_provider")
                            .from(Alias::new("llm_models"), Alias::new("provider_id"))
                            .to(Alias::new("llm_providers"), Alias::new("id")),
                    )
                    .to_owned(),
            )
            .await?;

        // 3. model → model_id 列改型（存量值直接丢弃，见设计要点 2）
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("agent_defs"))
                    .drop_column(Alias::new("model"))
                    .add_column(ColumnDef::new(Alias::new("model_id")).big_integer())
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("chat_conversations"))
                    .drop_column(Alias::new("model"))
                    .add_column(ColumnDef::new(Alias::new("model_id")).big_integer())
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 反向：删除两表；恢复旧字符串 model 列（存量已被丢弃，恢复为可空列即可回滚）
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("agent_defs"))
                    .drop_column(Alias::new("model_id"))
                    .add_column(ColumnDef::new(Alias::new("model")).string_len(128))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("chat_conversations"))
                    .drop_column(Alias::new("model_id"))
                    .add_column(ColumnDef::new(Alias::new("model")).string())
                    .to_owned(),
            )
            .await?;

        manager
            .drop_table(Table::drop().table(Alias::new("llm_models")).to_owned())
            .await?;
        manager
            .drop_table(Table::drop().table(Alias::new("llm_providers")).to_owned())
            .await?;
        Ok(())
    }
}