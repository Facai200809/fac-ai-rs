//! 增量迁移：AI 交互可观测日志表（ADR-062）。
//!
//! 建 `ai_interaction_logs` 表（`entity_base_with_tenant!` 四固定字段 + 业务字段），
//! 每次推理（一个 turn）的每个可观测元素一行：系统提示词 / 请求消息坐标 /
//! 思考 / 正文 / 工具调用 / 工具返回 / 失败原因，content 不截断。
//! 索引：追溯坐标（conversation_id + batch + turn）、用户维度（tenant_id + user_id）。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.create_table(create_ai_interaction_logs()).await?;

        // 追溯坐标索引（按会话 + batch + turn 还原一次推理）
        manager
            .create_index(
                Index::create()
                    .name("idx_ai_interaction_logs_trace")
                    .table(Alias::new("ai_interaction_logs"))
                    .col(Alias::new("conversation_id"))
                    .col(Alias::new("batch"))
                    .col(Alias::new("turn"))
                    .to_owned(),
            )
            .await?;

        // 用户维度索引（按用户/租户排查）
        manager
            .create_index(
                Index::create()
                    .name("idx_ai_interaction_logs_user")
                    .table(Alias::new("ai_interaction_logs"))
                    .col(Alias::new("tenant_id"))
                    .col(Alias::new("user_id"))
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
                    .table(Alias::new("ai_interaction_logs"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }
}

/// 创建 ai_interaction_logs 表（`entity_base_with_tenant` 四固定字段 + 业务字段）。
fn create_ai_interaction_logs() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("ai_interaction_logs"))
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
        .col(ColumnDef::new(Alias::new("seq")).integer().not_null())
        .col(
            ColumnDef::new(Alias::new("role"))
                .string_len(32)
                .not_null(),
        )
        .col(
            ColumnDef::new(Alias::new("entry_type"))
                .string_len(32)
                .not_null(),
        )
        .col(
            ColumnDef::new(Alias::new("content"))
                .json_binary()
                .not_null(),
        )
        .col(
            ColumnDef::new(Alias::new("model_name"))
                .string_len(128)
                .null(),
        )
        .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
        .to_owned()
}
