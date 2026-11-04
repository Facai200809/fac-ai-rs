//! 增量迁移：LLM 调用 usage 计费记录表（ADR-061）。
//!
//! 建 `llm_usage_records` 表（`entity_base_with_tenant!` 四固定字段 + 业务字段），
//! 每次推理一行：输入/输出 token + 成本，关联 tenant / user / conversation / batch / turn。
//! 索引：按用户聚合（tenant_id + user_id）、按会话明细（conversation_id）。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.create_table(create_llm_usage_records()).await?;

        // 用户维度聚合索引（按用户/租户出账）
        manager
            .create_index(
                Index::create()
                    .name("idx_llm_usage_records_user")
                    .table(Alias::new("llm_usage_records"))
                    .col(Alias::new("tenant_id"))
                    .col(Alias::new("user_id"))
                    .to_owned(),
            )
            .await?;

        // 会话维度明细索引
        manager
            .create_index(
                Index::create()
                    .name("idx_llm_usage_records_conversation")
                    .table(Alias::new("llm_usage_records"))
                    .col(Alias::new("conversation_id"))
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 索引随表删除
        manager
            .drop_table(
                Table::drop()
                    .table(Alias::new("llm_usage_records"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }
}

/// 创建 llm_usage_records 表（`entity_base_with_tenant` 四固定字段 + 业务字段）。
fn create_llm_usage_records() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("llm_usage_records"))
        .col(
            ColumnDef::new(Alias::new("id"))
                .big_integer()
                .not_null()
                .primary_key(),
        )
        .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
        .col(
            ColumnDef::new(Alias::new("conversation_id"))
                .big_integer()
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("user_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("batch")).integer().not_null())
        .col(ColumnDef::new(Alias::new("turn")).integer().not_null())
        .col(
            ColumnDef::new(Alias::new("model_name"))
                .string_len(128)
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("input_tokens")).big_integer().not_null())
        .col(
            ColumnDef::new(Alias::new("output_tokens"))
                .big_integer()
                .not_null(),
        )
        .col(
            ColumnDef::new(Alias::new("cost_usd"))
                .double()
                .not_null()
                .default(0.0),
        )
        .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
        .to_owned()
}
