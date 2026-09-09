//! 增量迁移：为 `agent_skills` 添加 `allowed_tools`（JSONB）列。
//!
//! 技能激活期间的工具白名单，结构为 JSON 字符串数组（如 `["read_file","run_script_by_deno"]`），
//! 可为 NULL——未声明时按默认策略放行（前端表单通过 create / preview 接口维护）。
//!
//! 增量迁移标准模板：参考 `m20260822_000002_mcp_tools_jsonb`。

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
                    .table(Alias::new("agent_skills"))
                    .add_column(
                        ColumnDef::new(Alias::new("allowed_tools")).json_binary().null(),
                    )
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("agent_skills"))
                    .drop_column(Alias::new("allowed_tools"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }
}