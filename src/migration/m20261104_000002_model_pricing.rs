//! 增量迁移：模型单价可配置与计费拍照（ADR-063）。
//!
//! - `llm_models` 新增 `input_price` / `output_price`（元/M，每百万 token 的人民币单价，
//!   NOT NULL DEFAULT 0.0，0.0 = 未定价），超管经模型 CRUD 配置。
//! - `llm_usage_records` 新增 `input_price` / `output_price`（计费时点单价快照，元/M）与
//!   `cost_cny`（本次调用成本，元）——拍照语义：价格后续调整不影响历史行。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // llm_models：可配置单价（元/M）
        manager
            .alter_table(alter_llm_models_add_prices())
            .await?;
        // llm_usage_records：计费时点单价快照 + 人民币成本
        manager
            .alter_table(alter_llm_usage_records_add_snapshot())
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("llm_usage_records"))
                    .drop_column(Alias::new("input_price"))
                    .drop_column(Alias::new("output_price"))
                    .drop_column(Alias::new("cost_cny"))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("llm_models"))
                    .drop_column(Alias::new("input_price"))
                    .drop_column(Alias::new("output_price"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }
}

/// llm_models 增加输入/输出单价列（元/M，默认 0.0 = 未定价）。
fn alter_llm_models_add_prices() -> TableAlterStatement {
    Table::alter()
        .table(Alias::new("llm_models"))
        .add_column(ColumnDef::new(Alias::new("input_price")).double().not_null().default(0.0))
        .add_column(ColumnDef::new(Alias::new("output_price")).double().not_null().default(0.0))
        .to_owned()
}

/// llm_usage_records 增加单价快照与人民币成本列。
fn alter_llm_usage_records_add_snapshot() -> TableAlterStatement {
    Table::alter()
        .table(Alias::new("llm_usage_records"))
        .add_column(ColumnDef::new(Alias::new("input_price")).double().not_null().default(0.0))
        .add_column(ColumnDef::new(Alias::new("output_price")).double().not_null().default(0.0))
        .add_column(ColumnDef::new(Alias::new("cost_cny")).double().not_null().default(0.0))
        .to_owned()
}
