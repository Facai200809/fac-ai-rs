//! 增量迁移：`chat_conversations.max_turns` 列默认值 50 → 0（ADR-005 默认无限制）。
//!
//! 仅改列默认值，存量行数据不变；down() 回滚恢复默认值 50。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, ColumnDef, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 默认值 50 → 0（无限制，ADR-005）；存量行值不变
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("chat_conversations"))
                    .modify_column(
                        ColumnDef::new(Alias::new("max_turns"))
                            .integer()
                            .not_null()
                            .default(0),
                    )
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 回滚：恢复默认值 50
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("chat_conversations"))
                    .modify_column(
                        ColumnDef::new(Alias::new("max_turns"))
                            .integer()
                            .not_null()
                            .default(50),
                    )
                    .to_owned(),
            )
            .await?;
        Ok(())
    }
}
