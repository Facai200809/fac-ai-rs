//! 增量迁移：`skill_import_jobs` 建表（skill 导入异步队列，zip 方案）。
//!
//! 对应契约：spec/database-contract.md（skill_import_jobs）、spec/migration-contract.md（m20260903_000001）。
//! 表结构：entity_base_with_tenant 四固定字段 + 导入任务字段；
//! 队列消费者（worker）按 status='pending' AND deleted_at IS NULL 领取，见 worker/skill_import.rs。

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
                    .table(Alias::new("skill_import_jobs"))
                    .col(
                        ColumnDef::new(Alias::new("id"))
                            .big_integer()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("user_id")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("status")).string_len(16).not_null())
                    .col(ColumnDef::new(Alias::new("filename")).string_len(512).not_null())
                    .col(ColumnDef::new(Alias::new("staging_zip_path")).string_len(1024).not_null())
                    .col(ColumnDef::new(Alias::new("description")).text().null())
                    .col(ColumnDef::new(Alias::new("skill_name")).string_len(64).null())
                    .col(ColumnDef::new(Alias::new("file_count")).big_integer().null())
                    .col(ColumnDef::new(Alias::new("error_message")).text().null())
                    .col(ColumnDef::new(Alias::new("claimed_at")).big_integer().null())
                    .col(ColumnDef::new(Alias::new("completed_at")).big_integer().null())
                    .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
                    .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
                    .to_owned(),
            )
            .await?;
        // 队列领取索引：按 status=created_at 领取最早的 pending job
        manager
            .create_index(
                Index::create()
                    .name("idx_skill_import_jobs_status")
                    .table(Alias::new("skill_import_jobs"))
                    .col(Alias::new("status"))
                    .col(Alias::new("created_at"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Alias::new("skill_import_jobs")).to_owned())
            .await?;
        Ok(())
    }
}