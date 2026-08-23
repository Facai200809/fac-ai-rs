//! 增量迁移：为 `agent_mcp_servers` 添加 `tools`（JSONB）列。
//!
//! create / inspect 握手拉到工具清单后落库缓存；列可空（未同步过为 NULL）。
//! 结构为 JSON 数组，元素即 `McpToolInfo`（name / description / input_schema）。
//!
//! 增量迁移标准模板：参考 `m20260801_000002_add_user_email_phone`。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, ColumnDef, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("agent_mcp_servers"))
                    .add_column(ColumnDef::new(Alias::new("tools")).json_binary().null())
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("agent_mcp_servers"))
                    .drop_column(Alias::new("tools"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }
}