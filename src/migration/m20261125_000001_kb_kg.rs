//! 增量迁移：知识库三期知识图谱（ADR-067）。
//!
//! - 三张新表：`kb_entities`（实体）、`kb_entity_relations`（关系）、`kb_chunk_entities`
//!   （chunk↔entity 映射，LightRAG source_id 语义）；字段对齐 `entity_base_with_tenant!`。
//! - `kb_entities` 双向量列：`embedding vector(1024)` + `embedding_2048 vector(2048)`
//!   （与 kb_chunks 同口径；2048 用 halfvec 表达式 HNSW 索引，先例 m20261120_000001）。
//! - 唯一约束：实体 (kb_id, tenant_id, name_norm)；关系 (kb_id, tenant_id, src, dst, relation_type)；
//!   映射 (chunk_id, entity_id)——均限定 `WHERE deleted_at IS NULL`（软删后可重建）。
//! - `kb` 增 `kg_enabled BOOLEAN NOT NULL DEFAULT false`（kb 级建图开关，ADR-067 决策 6）。

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

const KB: &str = "kb";
const KB_ENTITIES: &str = "kb_entities";
const KB_ENTITY_RELATIONS: &str = "kb_entity_relations";
const KB_CHUNK_ENTITIES: &str = "kb_chunk_entities";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("CREATE EXTENSION IF NOT EXISTS vector")
            .await?;

        manager.create_table(create_kb_entities()).await?;
        manager.create_table(create_kb_entity_relations()).await?;
        manager.create_table(create_kb_chunk_entities()).await?;

        // 普通索引
        for (name, table, cols) in [
            ("idx_kb_entities_kb", KB_ENTITIES, vec!["kb_id", "tenant_id"]),
            (
                "idx_kb_rel_src",
                KB_ENTITY_RELATIONS,
                vec!["kb_id", "src_entity_id"],
            ),
            (
                "idx_kb_rel_dst",
                KB_ENTITY_RELATIONS,
                vec!["kb_id", "dst_entity_id"],
            ),
            (
                "idx_kb_chunk_entities_kb",
                KB_CHUNK_ENTITIES,
                vec!["kb_id", "entity_id"],
            ),
            ("idx_kb_chunk_entities_doc", KB_CHUNK_ENTITIES, vec!["chunk_id"]),
        ] {
            let mut idx = Index::create().to_owned();
            idx.name(name).table(Alias::new(table));
            for c in cols {
                idx.col(Alias::new(c));
            }
            manager.create_index(idx).await?;
        }

        // 唯一约束（部分唯一：软删后允许同名重建；raw SQL，sea-query 部分索引 DSL 不直观）
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE UNIQUE INDEX IF NOT EXISTS uq_kb_entities_norm
                 ON kb_entities (kb_id, tenant_id, name_norm) WHERE deleted_at IS NULL",
            )
            .await?;
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE UNIQUE INDEX IF NOT EXISTS uq_kb_entity_relations
                 ON kb_entity_relations (kb_id, tenant_id, src_entity_id, dst_entity_id, relation_type)
                 WHERE deleted_at IS NULL",
            )
            .await?;
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE UNIQUE INDEX IF NOT EXISTS uq_kb_chunk_entities
                 ON kb_chunk_entities (chunk_id, entity_id) WHERE deleted_at IS NULL",
            )
            .await?;

        // HNSW 向量索引（raw SQL，与 kb_chunks 同口径）
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE INDEX IF NOT EXISTS idx_kb_entities_hnsw
                 ON kb_entities USING hnsw (embedding vector_cosine_ops)",
            )
            .await?;
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE INDEX IF NOT EXISTS idx_kb_entities_hnsw_2048
                 ON kb_entities USING hnsw ((embedding_2048::halfvec(2048)) halfvec_cosine_ops)",
            )
            .await?;

        // kb 级建图开关（缺省 false：现网零行为变化，ADR-067 决策 6）
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE kb ADD COLUMN IF NOT EXISTS kg_enabled BOOLEAN NOT NULL DEFAULT false",
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("ALTER TABLE kb DROP COLUMN IF EXISTS kg_enabled")
            .await?;
        // HNSW/唯一索引随表删除
        for table in [KB_CHUNK_ENTITIES, KB_ENTITY_RELATIONS, KB_ENTITIES] {
            manager
                .drop_table(Table::drop().table(Alias::new(table)).to_owned())
                .await?;
        }
        Ok(())
    }
}

/// tenant 表四固定字段 + 业务字段的公共列（与一期迁移同款助手）。
fn base_cols(t: &mut TableCreateStatement) {
    t.col(
        ColumnDef::new(Alias::new("id"))
            .big_integer()
            .not_null()
            .primary_key(),
    )
    .col(ColumnDef::new(Alias::new("tenant_id")).big_integer().not_null())
    .col(ColumnDef::new(Alias::new("created_at")).big_integer().not_null())
    .col(ColumnDef::new(Alias::new("updated_at")).big_integer().not_null())
    .col(ColumnDef::new(Alias::new("deleted_at")).big_integer().null());
}

fn create_kb_entities() -> TableCreateStatement {
    let mut t = Table::create();
    t.table(Alias::new(KB_ENTITIES));
    base_cols(&mut t);
    t.col(ColumnDef::new(Alias::new("kb_id")).big_integer().not_null())
        // 归一后规范名（trim + 小写 + 全角→半角），唯一约束键
        .col(ColumnDef::new(Alias::new("name")).text().not_null())
        .col(ColumnDef::new(Alias::new("name_norm")).text().not_null())
        .col(ColumnDef::new(Alias::new("entity_type")).text().not_null().default(""))
        .col(ColumnDef::new(Alias::new("description")).text().not_null().default(""))
        .col(
            ColumnDef::new(Alias::new("aliases"))
                .array(ColumnType::String(StringLen::None))
                .not_null()
                .default("{}"),
        )
        // 名+类型向量（与 kb_chunks 同维度双列口径）
        .col(ColumnDef::new(Alias::new("embedding")).custom(Alias::new("vector(1024)")).null())
        .col(
            ColumnDef::new(Alias::new("embedding_2048"))
                .custom(Alias::new("vector(2048)"))
                .null(),
        )
        .col(
            ColumnDef::new(Alias::new("embedding_model"))
                .text()
                .not_null()
                .default(""),
        )
        // 抽到次数（同名/相似实体合并时累加）
        .col(
            ColumnDef::new(Alias::new("weight"))
                .integer()
                .not_null()
                .default(1),
        );
    t
}

fn create_kb_entity_relations() -> TableCreateStatement {
    let mut t = Table::create();
    t.table(Alias::new(KB_ENTITY_RELATIONS));
    base_cols(&mut t);
    t.col(ColumnDef::new(Alias::new("kb_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("src_entity_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("dst_entity_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("relation_type")).text().not_null().default(""))
        .col(ColumnDef::new(Alias::new("description")).text().not_null().default(""))
        // global keywords（text[]，high-level 检索载体）
        .col(
            ColumnDef::new(Alias::new("keywords"))
                .array(ColumnType::String(StringLen::None))
                .not_null()
                .default("{}"),
        )
        .col(
            ColumnDef::new(Alias::new("weight"))
                .integer()
                .not_null()
                .default(1),
        );
    t
}

fn create_kb_chunk_entities() -> TableCreateStatement {
    let mut t = Table::create();
    t.table(Alias::new(KB_CHUNK_ENTITIES));
    base_cols(&mut t);
    t.col(ColumnDef::new(Alias::new("kb_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("chunk_id")).big_integer().not_null())
        .col(ColumnDef::new(Alias::new("entity_id")).big_integer().not_null());
    t
}
