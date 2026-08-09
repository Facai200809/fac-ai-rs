//! 增量迁移：`agent_run_jobs` 建表（Gateway chat 端点 → PG 队列）。
//!
//! Gateway 收到 POST /chat 后将 agent run 任务写入此表，
//! 独立 Worker 进程消费队列执行 LoopEngine 并通过 Redis pub/sub 发布 AG-UI 事件。
//!
//! 表结构：entity_base_with_tenant 四固定字段 + 队列调度字段；
//! 索引：status + created_at（worker 轮询 pending）、conversation_id（会话维度查询）。
//! 对应契约：spec/api-contract.md（智能体对话）、spec/database-contract.md、spec/migration-contract.md。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(create_run_jobs())
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_run_jobs_pending")
                    .table(Alias::new("agent_run_jobs"))
                    .col(Alias::new("status"))
                    .col(Alias::new("created_at"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_run_jobs_conv")
                    .table(Alias::new("agent_run_jobs"))
                    .col(Alias::new("conversation_id"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new("agent_run_jobs")).to_owned())
            .await?;
        Ok(())
    }
}

/// 创建 agent_run_jobs 表（entity_base_with_tenant 四固定字段 + 业务字段）
fn create_run_jobs() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("agent_run_jobs"))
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
            ColumnDef::new(Alias::new("user_id"))
                .big_integer()
                .not_null(),
        )
        // 队列业务字段
        .col(
            ColumnDef::new(Alias::new("job_type"))
                .string_len(16)
                .not_null()
                .default("run"),
        )
        .col(ColumnDef::new(Alias::new("input_text")).text().null())
        .col(ColumnDef::new(Alias::new("resume_payload")).json_binary().null())
        .col(ColumnDef::new(Alias::new("run_id_hint")).string_len(64).null())
        .col(ColumnDef::new(Alias::new("extra")).json_binary().null())
        .col(
            ColumnDef::new(Alias::new("status"))
                .string_len(16)
                .not_null()
                .default("pending"),
        )
        .col(ColumnDef::new(Alias::new("error_message")).text().null())
        .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("claimed_at")).big_integer().null())
        .col(ColumnDef::new(Alias::new("completed_at")).big_integer().null())
        .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
        .to_owned()
}
