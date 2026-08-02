//! 增量迁移：chat_messages.content 列类型 VARCHAR → JSONB。
//!
//! master loop 的消息 content 是结构化的 `Vec<ContentBlock>`（含文本块、工具调用块、
//! 工具结果块），需要 JSONB 类型存储。PostgreSQL 的 ALTER COLUMN TYPE JSONB USING
//! 语法将已有文本数据尝试转为 JSONB。
//!
//! 对应 Entity 改动：`shared/models/chat::message` 的 content 字段 `String → Json`。

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // PostgreSQL 专有语法：ALTER COLUMN ... TYPE JSONB USING ...
        // 将已有 VARCHAR content 视为 JSON 文本转为 JSONB。
        // 若已有数据不是合法 JSON，需先清理；当前阶段 chat_messages 无生产数据。
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE chat_messages ALTER COLUMN content TYPE JSONB USING content::jsonb",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE chat_messages ALTER COLUMN content TYPE VARCHAR USING content::text",
            )
            .await?;
        Ok(())
    }
}
