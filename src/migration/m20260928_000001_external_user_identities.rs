//! 增量迁移：外部用户身份（ADR-058 决策 2 / 4，plan 057-058 步骤 01）。
//!
//! 三步：
//! 1. `sys_users` 增 `kind` 列（`VARCHAR(16) NOT NULL DEFAULT 'platform'`）——
//!    存量行自动归类为平台用户，**上线零回填、零停服**（ADR-058 理由 4）。
//! 2. 建 `ext_user_identities` 表（`entity_base_with_tenant!` 四固定字段 + 业务字段）——
//!    承载「(租户, 应用, 外部标识) → 影子 `sys_users.id`」映射。
//! 3. 建 3 条索引（1 条部分唯一 + 2 条普通）。
//!
//! 对应契约：`spec/database-contract.md` §5（ext_user_identities）、
//! `spec/migration-contract.md`（m20260928_000001）。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 1) sys_users 增 kind 列（存量行按 DB 默认值归类，无需数据回填）
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("sys_users"))
                    .add_column(
                        ColumnDef::new(Alias::new("kind"))
                            .string_len(16)
                            .not_null()
                            .default("platform"),
                    )
                    .to_owned(),
            )
            .await?;

        // 2) ext_user_identities 建表
        manager.create_table(create_ext_user_identities()).await?;

        // 3a) 影子行反查索引（(tenant, app, ext_id) → 用户后，按 user_id 查映射用）
        manager
            .create_index(
                Index::create()
                    .name("idx_ext_user_identities_user_id")
                    .table(Alias::new("ext_user_identities"))
                    .col(Alias::new("user_id"))
                    .to_owned(),
            )
            .await?;

        // 3b) tenant 维度索引（租户列表 / 清理）
        manager
            .create_index(
                Index::create()
                    .name("idx_ext_user_identities_tenant_id")
                    .table(Alias::new("ext_user_identities"))
                    .col(Alias::new("tenant_id"))
                    .to_owned(),
            )
            .await?;

        // 3c) 身份映射唯一键：**部分唯一索引**（`WHERE deleted_at IS NULL`），
        //     跟随项目全部既有部分唯一索引的惯例（uk_agent_skills_tenant_name 等，
        //     database-contract.md §6）——软删（解绑）后允许同一外部标识重新开户。
        //     sea-query 的 Index builder 无 condition 方法，用原生 SQL 表达。
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE UNIQUE INDEX uk_ext_user_identities_app_external \
                 ON ext_user_identities (tenant_id, app_id, external_user_id) \
                 WHERE deleted_at IS NULL",
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 反序：索引随表删除 → drop 表 → drop 列
        manager
            .drop_table(
                Table::drop()
                    .table(Alias::new("ext_user_identities"))
                    .to_owned(),
            )
            .await?;

        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("sys_users"))
                    .drop_column(Alias::new("kind"))
                    .to_owned(),
            )
            .await?;

        Ok(())
    }
}

/// 创建 ext_user_identities 表（`entity_base_with_tenant` 四固定字段 + 业务字段）。
///
/// `external_user_id` 用 `VARCHAR(256)` 而非 `TEXT`：它是唯一键的组成部分，
/// PostgreSQL 的 B-tree 索引对超长键有限制（~1/3 page），定长给足余量同时保住索引可用。
fn create_ext_user_identities() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("ext_user_identities"))
        .col(
            ColumnDef::new(Alias::new("id"))
                .big_integer()
                .not_null()
                .primary_key(),
        )
        .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("app_id")).string_len(64).not_null())
        .col(
            ColumnDef::new(Alias::new("external_user_id"))
                .string_len(256)
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("user_id")).big_integer().not_null())
        .col(
            ColumnDef::new(Alias::new("display_name"))
                .string_len(256)
                .null(),
        )
        .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
        .to_owned()
}
