//! 增量迁移：退役美元计费口径（ADR-063 修订）。
//!
//! - `llm_usage_records` DROP `cost_usd`——人民币 `cost_cny`（ADR-063 拍照单价 × token）
//!   已是唯一出账口径，美元快照列退役；
//! - `chat_conversations` / `agent_run_snapshots` / `agent_defs` 的美元预算列
//!   RENAME 为 cny 列名——语义自成本口径统一日起即为人民币，仅列名对齐。
//! 逐条独立执行：RENAME 语句无 IF EXISTS 幂等形式，单条失败可准确定位。

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();

        // usage 行：美元成本列退役（人民币 cost_cny 为唯一口径）
        conn.execute_unprepared(
            "ALTER TABLE llm_usage_records DROP COLUMN IF EXISTS cost_usd",
        )
        .await?;

        // 预算列改名：usd → cny（口径早已统一为人民币，列名对齐）
        conn.execute_unprepared(
            "ALTER TABLE chat_conversations RENAME COLUMN max_cost_usd TO max_cost_cny",
        )
        .await?;
        conn.execute_unprepared(
            "ALTER TABLE chat_conversations RENAME COLUMN total_cost_usd TO total_cost_cny",
        )
        .await?;
        conn.execute_unprepared(
            "ALTER TABLE agent_run_snapshots RENAME COLUMN cost_usd TO cost_cny",
        )
        .await?;
        conn.execute_unprepared(
            "ALTER TABLE agent_defs RENAME COLUMN max_cost_usd TO max_cost_cny",
        )
        .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();

        // usage 行：恢复美元成本列（默认 0.0，历史美元值不可再生）
        conn.execute_unprepared(
            "ALTER TABLE llm_usage_records ADD COLUMN IF NOT EXISTS cost_usd double precision NOT NULL DEFAULT 0.0",
        )
        .await?;

        // 预算列改回原名
        conn.execute_unprepared(
            "ALTER TABLE chat_conversations RENAME COLUMN max_cost_cny TO max_cost_usd",
        )
        .await?;
        conn.execute_unprepared(
            "ALTER TABLE chat_conversations RENAME COLUMN total_cost_cny TO total_cost_usd",
        )
        .await?;
        conn.execute_unprepared(
            "ALTER TABLE agent_run_snapshots RENAME COLUMN cost_cny TO cost_usd",
        )
        .await?;
        conn.execute_unprepared(
            "ALTER TABLE agent_defs RENAME COLUMN max_cost_cny TO max_cost_usd",
        )
        .await?;

        Ok(())
    }
}
