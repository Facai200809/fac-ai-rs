//! 增量迁移：`chat_conversations` 新增 `artifact_paths text[]` 列。
//!
//! 会话级产物路径索引（ADR-028 决策 2）——write_file 完整成功后追加一条
//! workspace 相对路径，随 StepEnd checkpoint 同事务落库（步骤 3）。
//! 对应契约：spec/database-contract.md、spec/migration-contract.md。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 采用原生 SQL（PG 数组字面量默认值经 sea-orm-migration builder 表达不稳，
        // 原生 SQL 语义最确定；对齐 m20260801_000003 execute_unprepared 先例）：
        // ALTER TABLE chat_conversations
        //   ADD COLUMN artifact_paths text[] NOT NULL DEFAULT '{}'::text[]
        manager
            .get_connection()
            .execute_unprepared(
                r#"ALTER TABLE chat_conversations
                   ADD COLUMN artifact_paths text[] NOT NULL DEFAULT '{}'::text[]"#,
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // ALTER TABLE chat_conversations DROP COLUMN artifact_paths
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("chat_conversations"))
                    .drop_column(Alias::new("artifact_paths"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }
}
