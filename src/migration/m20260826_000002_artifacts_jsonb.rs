//! 增量迁移：`chat_conversations.artifact_paths text[]` → `artifacts jsonb`。
//!
//! 会话级产物索引改为 jsonb 数组，元素对齐 artifact raw 事件字段
//! (`path` / `suffix` / `size`，ADR-028 决策 5 修订)——text[] 仅存 path，
//! 无法表达 suffix / size；历史字符串按 `{ "path", "suffix", "size": "" }` 迁移
//! （suffix 由文件名公共扩展名推导；size 历史数据无从恢复，置空串，等待下次
//! write_file 完整写入覆盖）。
//! 对应契约：spec/database-contract.md、spec/migration-contract.md。

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 单条 SQL 完成三步（原子，免独立事务）：
        //   1. 新增 artifacts jsonb NOT NULL（default '[]' 保证存量行在回填前满足约束）
        //   2. 由 artifact_paths 逐元素映射为 { path, suffix, size:"" } 对象
        //      - suffix 取路径最后一个点后的公共扩展名（去点小写）；无扩展名 → ''
        //      - size 历史无从恢复，置 ""，等待下次 write_file 覆盖
        //   3. 删除旧列 artifact_paths
        manager
            .get_connection()
            .execute_unprepared(
                r#"ALTER TABLE chat_conversations ADD COLUMN artifacts jsonb NOT NULL DEFAULT '[]'::jsonb;
                   UPDATE chat_conversations
                   SET artifacts = COALESCE((
                       SELECT jsonb_agg(jsonb_build_object(
                           'path', e,
                           'suffix', COALESCE(lower(substring(e FROM '\.([^.]+)$')), ''),
                           'size', ''
                       ))
                       FROM unnest(artifact_paths) AS e
                   ), '[]'::jsonb);
                   ALTER TABLE chat_conversations DROP COLUMN artifact_paths;"#,
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 反向迁移：artifacts jsonb 数组还原为 text[] 路径清单（仅保留 path）
        manager
            .get_connection()
            .execute_unprepared(
                r#"ALTER TABLE chat_conversations ADD COLUMN artifact_paths text[] NOT NULL DEFAULT '{}'::text[];
                   UPDATE chat_conversations
                   SET artifact_paths = COALESCE((
                       SELECT array_agg(e->>'path')
                       FROM jsonb_array_elements(artifacts) AS e
                   ), '{}'::text[]);
                   ALTER TABLE chat_conversations DROP COLUMN artifacts;"#,
            )
            .await?;
        Ok(())
    }
}