//! KG 图写入（ADR-067 决策 2/3）：抽取结果 → 归一合并 → 三表落库。
//!
//! 纯存储段，worker 与 kbval 共用（与 `pipeline.rs` 同下沉原则）。
//! 实体归一必做两层在本模块落地：
//! ① name_norm 唯一约束合并（weight 累加 / aliases 并集 / description 择长）；
//! ② 同类型向量相似合并（cosine >= `[kb].kg-similarity-threshold`，复用 pgvector）。

use sea_orm::{ActiveModelTrait, ConnectionTrait, DatabaseConnection, Set, Statement};
use std::collections::HashMap;

use crate::shared::kb::chunker::Chunk;
use crate::shared::kb::embedding::EmbeddingProvider;
use crate::shared::kb::kg::{normalize_name, KgEntity, KgExtractResult, KgRelation};
use crate::shared::models::base;
use crate::shared::models::kb::{kb_chunk, kb_entity};

/// 抽取结果批量落库。
///
/// `results` 与 `chunks` 按 chunk.seq 对齐（`KgExtractor::extract` 输出）。
/// 返回 (新建实体数, 写入关系数)。失败 Err 上抛，由调用方决定降级语义
///（worker 不阻塞 ready / kbval 断言失败）。
#[allow(clippy::too_many_arguments)]
pub async fn apply_extract(
    db: &DatabaseConnection,
    provider: &dyn EmbeddingProvider,
    tenant_id: i64,
    kb_id: i64,
    document_id: i64,
    chunks: &[Chunk],
    results: &[(i32, KgExtractResult)],
    similarity_threshold: f32,
) -> anyhow::Result<(usize, usize)> {
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

    // chunk seq → chunk_id 反查（同文档内唯一）
    let chunk_rows = kb_chunk::Entity::find()
        .filter(kb_chunk::Column::DocumentId.eq(document_id))
        .filter(kb_chunk::Column::DeletedAt.is_null())
        .all(db)
        .await?;
    let chunk_id_by_seq: HashMap<i32, i64> = chunk_rows.into_iter().map(|c| (c.seq, c.id)).collect();

    // 收集全部待写入实体（名+类型），一次批量向量化
    let mut name_texts: Vec<String> = Vec::new();
    for (_, r) in results {
        for e in &r.entities {
            if !normalize_name(&e.name).is_empty() {
                name_texts.push(format!("{} {}", e.name.trim(), e.entity_type.trim()));
            }
        }
    }
    let name_vecs: Vec<Option<(Vec<f32>, u32)>> = if name_texts.is_empty() {
        Vec::new()
    } else {
        match provider.embed(&name_texts).await {
            Ok(v) => v.into_iter().map(|x| Some((x, provider.dim()))).collect(),
            // 实体向量缺失只影响相似合并与 KG 通道命中质量，不阻断写入
            Err(e) => {
                tracing::warn!(error = %e, "KG 实体向量化失败：仅名称归一合并");
                vec![None; name_texts.len()]
            }
        }
    };
    let mut vec_iter = name_vecs.into_iter();

    // 已有同归一名实体缓存（跨 chunk 合并，减少查询）
    let mut entity_by_norm: HashMap<String, i64> = HashMap::new();
    let mut inserted_entities = 0usize;
    let mut inserted_relations = 0usize;

    for (seq, result) in results {
        let Some(&chunk_id) = chunk_id_by_seq.get(seq) else {
            continue;
        };
        // 本 chunk 已建图则跳过（增量/重跑不重复付费，ADR-067 决策 6）
        if chunk_mapped(db, chunk_id).await? {
            // 跳过时仍消费向量占位，保持与实体顺序对齐
            for _ in 0..count_entities(result) {
                let _ = vec_iter.next();
            }
            continue;
        }

        let mut chunk_entity_ids: Vec<i64> = Vec::with_capacity(result.entities.len());
        for e in &result.entities {
            let norm = normalize_name(&e.name);
            let vec = if norm.is_empty() {
                let _ = vec_iter.next();
                continue;
            } else {
                vec_iter.next().flatten()
            };
            let entity_id = match entity_by_norm.get(&norm) {
                Some(id) => *id,
                None => {
                    // ① 名称归一合并
                    let existing = find_by_norm(db, kb_id, tenant_id, &norm).await?;
                    let id = match existing {
                        Some(model) => {
                            merge_entity(db, &model, e, vec.as_ref()).await?;
                            model.id
                        }
                        None => {
                            // ② 同类型向量相似合并（cosine >= 阈值）
                            let similar = match (&vec, e.entity_type.trim()) {
                                (Some((v, dim)), t) if !t.is_empty() => {
                                    find_similar(
                                        db,
                                        *dim,
                                        kb_id,
                                        tenant_id,
                                        t,
                                        v,
                                        similarity_threshold,
                                    )
                                    .await?
                                }
                                _ => None,
                            };
                            match similar {
                                Some(model) => {
                                    merge_entity(db, &model, e, vec.as_ref()).await?;
                                    model.id
                                }
                                None => {
                                    let id = insert_entity(
                                        db,
                                        tenant_id,
                                        kb_id,
                                        e,
                                        &norm,
                                        vec.as_ref(),
                                        provider.model(),
                                    )
                                    .await?;
                                    inserted_entities += 1;
                                    id
                                }
                            }
                        }
                    };
                    entity_by_norm.insert(norm, id);
                    id
                }
            };
            chunk_entity_ids.push(entity_id);
        }

        // 关系：实体名 → 归一名 → 实体 id（本 chunk 未抽到的实体名向库内反查）
        for r in &result.relations {
            let src_norm = normalize_name(&r.src_name);
            let dst_norm = normalize_name(&r.dst_name);
            let (Some(src_id), Some(dst_id)) = (
                resolve_entity(db, kb_id, tenant_id, &src_norm, &mut entity_by_norm).await?,
                resolve_entity(db, kb_id, tenant_id, &dst_norm, &mut entity_by_norm).await?,
            ) else {
                continue;
            };
            upsert_relation(db, tenant_id, kb_id, src_id, dst_id, r).await?;
            inserted_relations += 1;
        }

        // chunk ↔ entity 映射 upsert
        for entity_id in chunk_entity_ids {
            insert_chunk_entity(db, tenant_id, kb_id, chunk_id, entity_id).await?;
        }
    }
    Ok((inserted_entities, inserted_relations))
}

fn count_entities(result: &KgExtractResult) -> usize {
    result
        .entities
        .iter()
        .filter(|e| !normalize_name(&e.name).is_empty())
        .count()
}

/// chunk 是否已有建图映射（抽取缓存语义：非空即跳过重抽）。
async fn chunk_mapped(db: &DatabaseConnection, chunk_id: i64) -> anyhow::Result<bool> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            db.get_database_backend(),
            "SELECT 1 AS one FROM kb_chunk_entities
             WHERE chunk_id = $1 AND deleted_at IS NULL LIMIT 1",
            [chunk_id.into()],
        ))
        .await?;
    Ok(row.is_some())
}

async fn find_by_norm(
    db: &DatabaseConnection,
    kb_id: i64,
    tenant_id: i64,
    norm: &str,
) -> anyhow::Result<Option<kb_entity::Model>> {
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    Ok(kb_entity::Entity::find()
        .filter(kb_entity::Column::KbId.eq(kb_id))
        .filter(kb_entity::Column::TenantId.eq(tenant_id))
        .filter(kb_entity::Column::NameNorm.eq(norm))
        .filter(kb_entity::Column::DeletedAt.is_null())
        .one(db)
        .await?)
}

/// 同类型实体向量最近邻（cosine 相似度 >= 阈值）→ 合并候选。
async fn find_similar(
    db: &DatabaseConnection,
    dim: u32,
    kb_id: i64,
    tenant_id: i64,
    entity_type: &str,
    vec: &[f32],
    threshold: f32,
) -> anyhow::Result<Option<kb_entity::Model>> {
    let col = crate::shared::kb::embedding::dim_column(dim);
    let dist_expr = if dim == 2048 {
        format!("(e.{col}::halfvec(2048)) <=> ($1)::halfvec(2048)")
    } else {
        format!("e.{col} <=> $1")
    };
    let sql = format!(
        r#"
        SELECT e.* FROM kb_entities e
        WHERE e.deleted_at IS NULL AND e.kb_id = $2 AND e.tenant_id = $3
          AND e.{col} IS NOT NULL AND e.entity_type = $4
          AND 1 - ({dist_expr}) >= $5
        ORDER BY {dist_expr}
        LIMIT 1
    "#
    );
    let stmt = Statement::from_sql_and_values(
        db.get_database_backend(),
        sql,
        [
            pgvector::Vector::from(vec.to_vec()).into(),
            kb_id.into(),
            tenant_id.into(),
            entity_type.into(),
            (threshold as f64).into(),
        ],
    );
    let row = db.query_one_raw(stmt).await?;
    match row {
        Some(r) => Ok(Some(sea_orm::FromQueryResult::from_query_result(&r, "")?)),
        None => Ok(None),
    }
}

/// 合并到既有实体：weight+1、aliases 并集、description 择长、向量缺失时回填。
async fn merge_entity(
    db: &DatabaseConnection,
    model: &kb_entity::Model,
    e: &KgEntity,
    vec: Option<&(Vec<f32>, u32)>,
) -> anyhow::Result<()> {
    let mut aliases = model.aliases.clone();
    for a in &e.aliases {
        if !a.trim().is_empty() && !aliases.contains(a) {
            aliases.push(a.clone());
        }
    }
    let description = if model.description.chars().count() >= e.description.chars().count() {
        model.description.clone()
    } else {
        e.description.clone()
    };
    let mut active: kb_entity::ActiveModel = model.clone().into();
    active.weight = Set(model.weight + 1);
    active.aliases = Set(aliases);
    active.description = Set(description);
    active.updated_at = Set(base::now_millis());
    active.update(db).await?;

    // 既有实体缺向量而本次带向量 → 按维度选列回填
    if let Some((v, dim)) = vec {
        if model.embedding.is_none() && model.embedding_2048.is_none() {
            let col = crate::shared::kb::embedding::dim_column(*dim);
            let sql = format!(
                "UPDATE kb_entities SET {col} = $1, embedding_model = $2, updated_at = $3 WHERE id = $4"
            );
            db.execute_raw(Statement::from_sql_and_values(
                db.get_database_backend(),
                sql,
                [
                    pgvector::Vector::from(v.clone()).into(),
                    model.embedding_model.clone().into(),
                    base::now_millis().into(),
                    model.id.into(),
                ],
            ))
            .await?;
        }
    }
    Ok(())
}

async fn insert_entity(
    db: &DatabaseConnection,
    tenant_id: i64,
    kb_id: i64,
    e: &KgEntity,
    norm: &str,
    vec: Option<&(Vec<f32>, u32)>,
    model_name: &str,
) -> anyhow::Result<i64> {
    let (emb, emb2048) = match vec {
        Some((v, 2048)) => (None, Some(pgvector::Vector::from(v.clone()))),
        Some((v, _)) => (Some(pgvector::Vector::from(v.clone())), None),
        None => (None, None),
    };
    let active = kb_entity::ActiveModel {
        tenant_id: Set(tenant_id),
        kb_id: Set(kb_id),
        name: Set(e.name.trim().to_string()),
        name_norm: Set(norm.to_string()),
        entity_type: Set(e.entity_type.trim().to_string()),
        description: Set(e.description.clone()),
        aliases: Set(e.aliases.clone()),
        embedding: Set(emb),
        embedding_2048: Set(emb2048),
        embedding_model: Set(model_name.to_string()),
        weight: Set(1),
        ..Default::default()
    };
    let inserted = crate::shared::db::operator::insert(db, active).await?;
    Ok(inserted.id)
}

async fn resolve_entity(
    db: &DatabaseConnection,
    kb_id: i64,
    tenant_id: i64,
    norm: &str,
    cache: &mut HashMap<String, i64>,
) -> anyhow::Result<Option<i64>> {
    if norm.is_empty() {
        return Ok(None);
    }
    if let Some(id) = cache.get(norm) {
        return Ok(Some(*id));
    }
    let found = find_by_norm(db, kb_id, tenant_id, norm).await?;
    match found {
        Some(m) => {
            cache.insert(norm.to_string(), m.id);
            Ok(Some(m.id))
        }
        None => Ok(None),
    }
}

async fn upsert_relation(
    db: &DatabaseConnection,
    tenant_id: i64,
    kb_id: i64,
    src_id: i64,
    dst_id: i64,
    r: &KgRelation,
) -> anyhow::Result<()> {
    // 唯一约束 (kb_id, tenant_id, src, dst, relation_type)：命中则 weight+1
    //（keywords/description 首次写入保留，避免并发覆盖）
    let sql = r#"
        INSERT INTO kb_entity_relations
            (id, tenant_id, kb_id, src_entity_id, dst_entity_id, relation_type,
             description, keywords, weight, created_at, updated_at, deleted_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8::jsonb, 1, $9, $9, NULL)
        ON CONFLICT (kb_id, tenant_id, src_entity_id, dst_entity_id, relation_type)
        DO UPDATE SET weight = kb_entity_relations.weight + 1,
            updated_at = EXCLUDED.updated_at
    "#;
    let keywords_json = serde_json::to_string(&r.keywords)?;
    db.execute_raw(Statement::from_sql_and_values(
        db.get_database_backend(),
        sql,
        [
            base::next_id().into(),
            tenant_id.into(),
            kb_id.into(),
            src_id.into(),
            dst_id.into(),
            r.relation_type.trim().to_string().into(),
            r.description.clone().into(),
            keywords_json.into(),
            base::now_millis().into(),
        ],
    ))
    .await?;
    Ok(())
}

async fn insert_chunk_entity(
    db: &DatabaseConnection,
    tenant_id: i64,
    kb_id: i64,
    chunk_id: i64,
    entity_id: i64,
) -> anyhow::Result<()> {
    let sql = r#"
        INSERT INTO kb_chunk_entities
            (id, tenant_id, kb_id, chunk_id, entity_id, created_at, updated_at, deleted_at)
        VALUES ($1, $2, $3, $4, $5, $6, $6, NULL)
        ON CONFLICT (chunk_id, entity_id) WHERE deleted_at IS NULL DO NOTHING
    "#;
    db.execute_raw(Statement::from_sql_and_values(
        db.get_database_backend(),
        sql,
        [
            base::next_id().into(),
            tenant_id.into(),
            kb_id.into(),
            chunk_id.into(),
            entity_id.into(),
            base::now_millis().into(),
        ],
    ))
    .await?;
    Ok(())
}
