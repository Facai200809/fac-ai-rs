//! 增量迁移：租户 key（ADR-057 决策 2 / 14，plan 057-058 步骤 05）。
//!
//! 两步：
//! 1. 建 `sys_tenant_keys` 表（`entity_base_with_tenant!` 四固定字段 + 业务字段）——
//!    承载「一把 key = (tenant_id, app_id)」的凭据材料，明文本表不存。
//! 2. 建 2 条索引（1 条部分唯一 + 1 条普通）。
//!
//! 对应契约：`spec/database-contract.md` §5（sys_tenant_keys）、
//! `spec/migration-contract.md`（m20260928_000002）。
//!
//! 说明：**不设 `last_used_at`**（决策未要求、且每请求 UPDATE 是写放大）；
//! `app_id` **不建唯一索引**——同租户下多把 key 复用同一 `app_id` 是轮换的常态。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.create_table(create_tenant_keys()).await?;

        // 1) key_id 唯一：**部分唯一索引**（`WHERE deleted_at IS NULL`），
        //    跟随项目全部既有部分唯一索引的惯例（`uk_agent_skills_tenant_name` 等，
        //    database-contract.md §6）。sea-query 的 Index builder 无 condition 方法，
        //    用原生 SQL 表达。
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE UNIQUE INDEX uk_tenant_keys_key_id \
                 ON sys_tenant_keys (key_id) \
                 WHERE deleted_at IS NULL",
            )
            .await?;

        // 2) 租户维度索引（管理端列表 / 按租户清理）
        manager
            .create_index(
                Index::create()
                    .name("idx_tenant_keys_tenant_id")
                    .table(Alias::new("sys_tenant_keys"))
                    .col(Alias::new("tenant_id"))
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 索引随表删除
        manager
            .drop_table(Table::drop().table(Alias::new("sys_tenant_keys")).to_owned())
            .await?;
        Ok(())
    }
}

/// 创建 sys_tenant_keys 表（`entity_base_with_tenant` 四固定字段 + 业务字段）。
///
/// `secret_hash` 用 `VARCHAR(64)` 定长：SHA-256 hex 恒 64 字符，
/// 定长让「哈希算法被悄悄换掉」这件事在 DDL 层可见（换算法必然改长度）。
fn create_tenant_keys() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("sys_tenant_keys"))
        .col(
            ColumnDef::new(Alias::new("id"))
                .big_integer()
                .not_null()
                .primary_key(),
        )
        .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("key_id")).string_len(64).not_null())
        .col(
            ColumnDef::new(Alias::new("secret_hash"))
                .string_len(64)
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("app_id")).string_len(64).not_null())
        .col(
            ColumnDef::new(Alias::new("status"))
                .string_len(16)
                .not_null()
                .default("active"),
        )
        .col(ColumnDef::new(Alias::new("expires_at")).big_integer().null())
        .col(ColumnDef::new(Alias::new("name")).string_len(128).null())
        .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
        .to_owned()
}
