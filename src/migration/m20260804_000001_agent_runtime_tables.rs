//! Agent 运行时表结构增量迁移。
//!
//! 一次性将所有 agent 运行时表结构变更合为一个迁移文件：
//! - chat_conversations +5 运行时控制字段
//! - chat_messages +1 turn 字段
//! - agent_tool_executions 新建表
//! - mem_cold / mem_warm +2 语义分层字段
//! - mem_hot +1 conversation_id 字段 + 索引
//!
//! 对应 Entity 改动：shared/models/chat + shared/models/agent + shared/models/memory。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();

        // ── chat_conversations +5 运行时控制字段 ──
        conn.execute_unprepared(
            "ALTER TABLE chat_conversations
             ADD COLUMN IF NOT EXISTS status VARCHAR NOT NULL DEFAULT 'active',
             ADD COLUMN IF NOT EXISTS max_turns INTEGER NOT NULL DEFAULT 50,
             ADD COLUMN IF NOT EXISTS max_cost_usd DOUBLE PRECISION NOT NULL DEFAULT 5.0,
             ADD COLUMN IF NOT EXISTS total_turns INTEGER NOT NULL DEFAULT 0,
             ADD COLUMN IF NOT EXISTS total_cost_usd DOUBLE PRECISION NOT NULL DEFAULT 0.0",
        )
        .await?;

        // ── chat_messages +1 turn 字段 ──
        conn.execute_unprepared(
            "ALTER TABLE chat_messages
             ADD COLUMN IF NOT EXISTS turn INTEGER",
        )
        .await?;

        // ── agent_tool_executions 新建表 ──
        manager
            .create_table(create_tool_executions())
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_tool_exec_conv")
                    .table(Alias::new("agent_tool_executions"))
                    .col(Alias::new("conversation_id"))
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

        // ── mem_cold +2 语义分层字段 ──
        conn.execute_unprepared(
            "ALTER TABLE mem_cold
             ADD COLUMN IF NOT EXISTS source_conversation_id BIGINT,
             ADD COLUMN IF NOT EXISTS confidence DOUBLE PRECISION NOT NULL DEFAULT 0.5",
        )
        .await?;

        // ── mem_warm +2 语义分层字段 ──
        conn.execute_unprepared(
            "ALTER TABLE mem_warm
             ADD COLUMN IF NOT EXISTS source_conversation_id BIGINT,
             ADD COLUMN IF NOT EXISTS expires_at BIGINT",
        )
        .await?;

        // ── mem_hot +1 conversation_id 字段 + 索引 ──
        conn.execute_unprepared(
            "ALTER TABLE mem_hot
             ADD COLUMN IF NOT EXISTS conversation_id BIGINT",
        )
        .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_mem_hot_conv")
                    .table(Alias::new("mem_hot"))
                    .col(Alias::new("conversation_id"))
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();

        // mem_hot
        conn.execute_unprepared("ALTER TABLE mem_hot DROP COLUMN IF EXISTS conversation_id")
            .await?;
        // mem_warm
        conn.execute_unprepared(
            "ALTER TABLE mem_warm DROP COLUMN IF EXISTS source_conversation_id, DROP COLUMN IF EXISTS expires_at",
        )
        .await?;
        // mem_cold
        conn.execute_unprepared(
            "ALTER TABLE mem_cold DROP COLUMN IF EXISTS source_conversation_id, DROP COLUMN IF EXISTS confidence",
        )
        .await?;
        // agent_tool_executions
        manager
            .drop_table(Table::drop().table(Alias::new("agent_tool_executions")).to_owned())
            .await?;
        // chat_messages
        conn.execute_unprepared("ALTER TABLE chat_messages DROP COLUMN IF EXISTS turn")
            .await?;
        // chat_conversations
        conn.execute_unprepared(
            "ALTER TABLE chat_conversations
             DROP COLUMN IF EXISTS status,
             DROP COLUMN IF EXISTS max_turns,
             DROP COLUMN IF EXISTS max_cost_usd,
             DROP COLUMN IF EXISTS total_turns,
             DROP COLUMN IF EXISTS total_cost_usd",
        )
        .await?;

        Ok(())
    }
}

/// 创建 agent_tool_executions 表
fn create_tool_executions() -> TableCreateStatement {
    Table::create()
        .table(Alias::new("agent_tool_executions"))
        .col(
            ColumnDef::new(Alias::new("id"))
                .big_integer()
                .not_null()
                .primary_key(),
        )
        .col(
            ColumnDef::new(Alias::new("tenant_id"))
                .big_integer()
                .not_null(),
        )
        .col(
            ColumnDef::new(Alias::new("conversation_id"))
                .big_integer()
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("turn")).integer().not_null())
        .col(
            ColumnDef::new(Alias::new("tool_name"))
                .string_len(255)
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("tool_use_id")).string_len(255).null())
        .col(ColumnDef::new(Alias::new("args")).json_binary().null())
        .col(ColumnDef::new(Alias::new("result_summary")).text().null())
        .col(
            ColumnDef::new(Alias::new("is_error"))
                .boolean()
                .not_null()
                .default(false),
        )
        .col(ColumnDef::new(Alias::new("denied_by_hook")).string_len(255).null())
        .col(ColumnDef::new(Alias::new("duration_ms")).big_integer().null())
        .col(
            ColumnDef::new(Alias::new("created_at"))
                .big_integer()
                .not_null(),
        )
        .col(
            ColumnDef::new(Alias::new("updated_at"))
                .big_integer()
                .not_null(),
        )
        .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null())
        .to_owned()
}
