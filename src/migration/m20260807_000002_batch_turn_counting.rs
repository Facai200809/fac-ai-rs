//! 增量迁移：batch 轮次计数（ADR-006）——三表加 batch 列，快照另加 total_turns。
//!
//! - `chat_messages.batch`：可空（与 turn 对齐，NULL = 旧数据 / 未关联批次，视为 batch 1）
//! - `agent_tool_executions.batch`：NOT NULL DEFAULT 0（0 = 旧数据未划分批次，读取端归一为 batch 1）
//! - `agent_run_snapshots.batch` + `total_turns`：NOT NULL DEFAULT 0（快照恢复现场）
//! - 索引调整：`idx_tool_exec_conv_turn` → `idx_tool_exec_conv_batch_turn`
//!
//! down() 回滚：删除新列、恢复原复合索引（对称回滚）。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, ColumnDef, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 1. chat_messages 加 batch（存量消息 batch 为空 = 旧数据，视为 batch 1）
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("chat_messages"))
                    .add_column(ColumnDef::new(Alias::new("batch")).integer().null())
                    .to_owned(),
            )
            .await?;

        // 2. agent_tool_executions 加 batch（存量数据默认 0 = 未划分批次）
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("agent_tool_executions"))
                    .add_column(
                        ColumnDef::new(Alias::new("batch"))
                            .integer()
                            .not_null()
                            .default(0),
                    )
                    .to_owned(),
            )
            .await?;

        // 3. agent_run_snapshots 加 batch + total_turns（存量默认 0）
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("agent_run_snapshots"))
                    .add_column(
                        ColumnDef::new(Alias::new("batch"))
                            .integer()
                            .not_null()
                            .default(0),
                    )
                    .add_column(
                        ColumnDef::new(Alias::new("total_turns"))
                            .integer()
                            .not_null()
                            .default(0),
                    )
                    .to_owned(),
            )
            .await?;

        // 4. 索引：agent_tool_executions 复合索引 (conversation_id, turn)
        //    → (conversation_id, batch, turn)（可观测查询按 batch 过滤 + 窗口按 batch 排序）
        manager
            .drop_index(
                Index::drop()
                    .name("idx_tool_exec_conv_turn")
                    .table(Alias::new("agent_tool_executions"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_tool_exec_conv_batch_turn")
                    .table(Alias::new("agent_tool_executions"))
                    .col(Alias::new("conversation_id"))
                    .col(Alias::new("batch"))
                    .col(Alias::new("turn"))
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 索引：恢复原复合索引 (conversation_id, turn)，删除含 batch 版本
        manager
            .drop_index(
                Index::drop()
                    .name("idx_tool_exec_conv_batch_turn")
                    .table(Alias::new("agent_tool_executions"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_tool_exec_conv_turn")
                    .table(Alias::new("agent_tool_executions"))
                    .col(Alias::new("conversation_id"))
                    .col(Alias::new("turn"))
                    .to_owned(),
            )
            .await?;

        // 三表删列（对称回滚）
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("agent_run_snapshots"))
                    .drop_column(Alias::new("total_turns"))
                    .drop_column(Alias::new("batch"))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("agent_tool_executions"))
                    .drop_column(Alias::new("batch"))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("chat_messages"))
                    .drop_column(Alias::new("batch"))
                    .to_owned(),
            )
            .await?;

        Ok(())
    }
}
