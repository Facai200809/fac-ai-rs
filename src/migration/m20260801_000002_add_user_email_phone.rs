//! 增量迁移：为 sys_users 添加 email / phone 字段。
//!
//! 这是**增量迁移的标准模板**——展示 Entity 新增字段后如何编写迁移脚本。
//! 以后改 Entity 加字段，复制此文件改名即可。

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
                    .table(Alias::new("sys_users"))
                    .add_column(ColumnDef::new(Alias::new("email")).string().null())
                    .to_owned(),
            )
            .await?;

        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("sys_users"))
                    .add_column(ColumnDef::new(Alias::new("phone")).string().null())
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("sys_users"))
                    .drop_column(Alias::new("phone"))
                    .to_owned(),
            )
            .await?;

        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("sys_users"))
                    .drop_column(Alias::new("email"))
                    .to_owned(),
            )
            .await?;

        Ok(())
    }
}
