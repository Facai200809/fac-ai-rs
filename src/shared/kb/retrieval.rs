//! 检索服务（ADR-064 决策 7 + 门禁第 2/3 层）。
//!
//! `RetrievalStage` 为检索阶段抽象：一期唯一实现 `VectorRetrievalStage`
//!（pgvector cosine）；二期在此插入混合检索（FTS/稀疏向量）与三期的
//! `KgRetrievalStage`（实体/关系召回）参与融合，`kb_search` 工具签名不变。
//!
//! 门禁硬约束（ADR-064 决策 6，缺一不可）：
//! - 存储层隔离：检索 SQL 恒带 `kb_id = ANY(白名单)` + `tenant_id` 过滤；
//! - 服务层白名单：`service.rs` 以 agent_kb_bindings 为准校验，不信任调用方。

use pgvector::Vector;
use sea_orm::{ConnectionTrait, DatabaseConnection, Statement};
use serde::{Deserialize, Serialize};

use super::embedding::EmbeddingProvider;

/// 检索请求（kb_ids 必须已经过服务层白名单校验）。
#[derive(Clone, Debug)]
pub struct SearchRequest {
    pub tenant_id: i64,
    /// 允许检索的知识库白名单（来自 agent_kb_bindings，非调用方输入）
    pub kb_ids: Vec<i64>,
    pub query: String,
    pub top_k: usize,
}

/// 检索命中（引用溯源最小集 + 通道分数明细，ADR-065）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchHit {
    pub kb_id: i64,
    pub document_id: i64,
    pub chunk_id: i64,
    pub seq: i32,
    pub content: String,
    pub heading_path: Vec<String>,
    pub document_title: String,
    /// 最终排序分（单通道=通道分；融合=RRF 分；rerank 后=rerank 分），越大越相关
    pub score: f64,
    /// 向量通道 cosine 相似度（关键词通道命中 None）
    pub vector_score: Option<f64>,
    /// 关键词通道 ts_rank_cd（向量通道命中 None）
    pub keyword_score: Option<f64>,
    /// RRF 融合分（仅混合检索总入口填充）
    pub fused_score: Option<f64>,
    /// rerank 相关性分数（启用 rerank 时填充）
    pub rerank_score: Option<f64>,
    /// KG 通道分数（命中实体向量相似度 best，ADR-067；其余通道 None）
    pub kg_score: Option<f64>,
}

impl SearchHit {
    /// 从数据库行组装单通道命中（score 即通道分）。
    fn from_row(row: &sea_orm::QueryResult, score_col: &str, channel: Channel) -> anyhow::Result<Self> {
        let score = get_col_f64(row, score_col)?;
        let (vector_score, keyword_score) = match channel {
            Channel::Vector => (Some(score), None),
            Channel::Keyword => (None, Some(score)),
        };
        Ok(Self {
            kb_id: get_col(row, "kb_id")?,
            document_id: get_col(row, "document_id")?,
            chunk_id: get_col(row, "chunk_id")?,
            seq: get_col_i32(row, "seq")?,
            content: get_col_string(row, "content")?,
            heading_path: get_col_strings(row, "heading_path")?,
            document_title: get_col_string(row, "document_title")?,
            score,
            vector_score,
            keyword_score,
            fused_score: None,
            rerank_score: None,
            kg_score: None,
        })
    }
}

/// 检索通道（决定行的分数列与通道分数字段归属）。
#[derive(Clone, Copy, Debug)]
enum Channel {
    Vector,
    Keyword,
}

/// RRF 常数 k（ADR-065 决策 1：k=60 为 pgvector 官方示例默认，勿调参）。
pub const RRF_K: u32 = 60;

/// RRF 融合（纯函数）：各通道按名次 `Σ 1/(k+rank)` 汇总，同 chunk 跨通道累加。
///
/// 输出按融合分降序；`score`/`fused_score` 置融合分，通道分数字段保留；
/// 名次从 1 起，未进该通道名次的记 0（该项不累加）。
pub fn rrf_fuse(channels: &[Vec<SearchHit>], k: u32) -> Vec<SearchHit> {
    use std::collections::HashMap;
    let mut fused: HashMap<i64, (f64, SearchHit)> = HashMap::new();
    for channel in channels {
        for (rank, hit) in channel.iter().enumerate() {
            let contrib = 1.0 / (f64::from(k) + rank as f64 + 1.0);
            let entry = fused
                .entry(hit.chunk_id)
                .or_insert_with(|| (0.0, hit.clone()));
            entry.0 += contrib;
            // 跨通道合并分数明细（保留首通道的其余字段）
            if hit.vector_score.is_some() {
                entry.1.vector_score = hit.vector_score;
            }
            if hit.keyword_score.is_some() {
                entry.1.keyword_score = hit.keyword_score;
            }
            if hit.kg_score.is_some() {
                entry.1.kg_score = hit.kg_score;
            }
        }
    }
    let mut hits: Vec<SearchHit> = fused
        .into_values()
        .map(|(fused_score, mut hit)| {
            hit.score = fused_score;
            hit.fused_score = Some(fused_score);
            hit
        })
        .collect();
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    hits
}

/// 检索阶段抽象（二期/三期扩展点）。
#[async_trait::async_trait]
pub trait RetrievalStage: Send + Sync {
    /// 本阶段 embedding provider 的向量维度（检索按 kb.embedding_dim 选列）。
    fn dim(&self) -> u32;
    async fn search(&self, db: &DatabaseConnection, req: &SearchRequest) -> anyhow::Result<Vec<SearchHit>>;
}

/// 一期唯一实现：纯向量检索（pgvector HNSW cosine）。
pub struct VectorRetrievalStage {
    pub provider: std::sync::Arc<dyn EmbeddingProvider>,
}

#[async_trait::async_trait]
impl RetrievalStage for VectorRetrievalStage {
    fn dim(&self) -> u32 {
        self.provider.dim()
    }

    async fn search(
        &self,
        db: &DatabaseConnection,
        req: &SearchRequest,
    ) -> anyhow::Result<Vec<SearchHit>> {
        if req.kb_ids.is_empty() || req.query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let vectors = self.provider.embed(&[req.query.clone()]).await?;
        let qvec = vectors
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("embedding 返回为空"))?;
        let qvec = Vector::from(qvec);

        // 维度选列（ADR-064 修订 2026-11-20）：按 provider 维度选对应向量列
        // （1024 → embedding，2048 → embedding_2048，均为固定维度 HNSW 列）；
        // 一个查询向量只能与同维度向量比较，维度不一致的知识库在本查询中跳过
        //（白名单允许混维时，异维库静默排除，不报错不泄露存在性）。
        let dim = self.provider.dim();
        let col = super::embedding::dim_column(dim);
        // pgvector HNSW 原生 vector 索引上限 2000 维：2048 维列建的是 halfvec
        // 表达式索引（见迁移 m20261120_000001），查询侧同步 cast 才能命中索引。
        let (dist_expr, _qcast) = if dim == 2048 {
            (
                format!("(c.{col}::halfvec({dim})) <=> ($1)::halfvec({dim})"),
                "::halfvec(2048)",
            )
        } else {
            (format!("c.{col} <=> $1"), "")
        };
        // 列名/距离表达式来自常量映射，非用户输入，无注入面。
        let sql = format!(
            r#"
            SELECT c.id AS chunk_id, c.kb_id, c.document_id, c.seq, c.content,
                   c.heading_path, d.title AS document_title,
                   1 - ({dist_expr}) AS score
            FROM kb_chunks c
            JOIN kb_documents d ON d.id = c.document_id
            JOIN kb k ON k.id = c.kb_id AND k.deleted_at IS NULL
            WHERE c.deleted_at IS NULL
              AND d.deleted_at IS NULL
              AND c.tenant_id = $2
              AND c.kb_id = ANY($3)
              AND k.embedding_dim = $4
              AND c.{col} IS NOT NULL
              AND d.status = 'ready'
              AND d.stale = false
            ORDER BY {dist_expr}
            LIMIT $5
        "#
        );
        let stmt = Statement::from_sql_and_values(
            db.get_database_backend(),
            sql,
            [
                qvec.into(),
                req.tenant_id.into(),
                req.kb_ids.clone().into(),
                (dim as i32).into(),
                (req.top_k as i64).into(),
            ],
        );
        let rows = db.query_all_raw(stmt).await?;
        let mut hits = Vec::with_capacity(rows.len());
        for row in rows {
            hits.push(SearchHit::from_row(&row, "score", Channel::Vector)?);
        }
        Ok(hits)
    }
}

/// 关键词检索通道（ADR-065 决策 2）：`content_tsv @@ websearch_to_tsquery('simple', tokens)`。
///
/// tokens 由 `tokenizer::tokenize_for_fts` 生成（CJK bigram + latin 词元，与 ingestion
/// 写入口径同一函数）；`content_tsv` 为生成列（to_tsvector('simple', content_tokens)），
/// GIN 索引加速。过滤口径与向量通道完全一致（门禁第 3 层同源）。
pub struct KeywordRetrievalStage;

#[async_trait::async_trait]
impl RetrievalStage for KeywordRetrievalStage {
    fn dim(&self) -> u32 {
        0 // 关键词通道无向量维度，不参与维度选列
    }

    async fn search(
        &self,
        db: &DatabaseConnection,
        req: &SearchRequest,
    ) -> anyhow::Result<Vec<SearchHit>> {
        if req.kb_ids.is_empty() {
            return Ok(Vec::new());
        }
        let tokens = super::tokenizer::tokenize_for_fts(&req.query);
        let tsquery = super::tokenizer::tokens_to_tsquery(&tokens);
        if tsquery.is_empty() {
            return Ok(Vec::new());
        }
        // 列名来自常量映射，查询词经参数绑定，无注入面。
        let sql = r#"
            SELECT c.id AS chunk_id, c.kb_id, c.document_id, c.seq, c.content,
                   c.heading_path, d.title AS document_title,
                   ts_rank_cd(c.content_tsv, query) AS score
            FROM kb_chunks c
            JOIN kb_documents d ON d.id = c.document_id
            JOIN kb k ON k.id = c.kb_id AND k.deleted_at IS NULL
            CROSS JOIN websearch_to_tsquery('simple', $1) query
            WHERE c.deleted_at IS NULL
              AND d.deleted_at IS NULL
              AND c.tenant_id = $2
              AND c.kb_id = ANY($3)
              AND c.content_tsv @@ query
              AND d.status = 'ready'
              AND d.stale = false
            ORDER BY score DESC
            LIMIT $4
        "#;
        let stmt = Statement::from_sql_and_values(
            db.get_database_backend(),
            sql,
            [
                tsquery.into(),
                req.tenant_id.into(),
                req.kb_ids.clone().into(),
                (req.top_k as i64).into(),
            ],
        );
        let rows = db.query_all_raw(stmt).await?;
        let mut hits = Vec::with_capacity(rows.len());
        for row in rows {
            hits.push(SearchHit::from_row(&row, "score", Channel::Keyword)?);
        }
        Ok(hits)
    }
}

/// 恒空检索 stage（向量通道不可用时的显式降级载体：`--no-vector` 离线评测、
/// 管理面 hit-test 无内联 provider 等），混合检索自动退化为仅关键词通道。
pub struct NullRetrievalStage;

#[async_trait::async_trait]
impl RetrievalStage for NullRetrievalStage {
    fn dim(&self) -> u32 {
        0
    }
    async fn search(&self, _db: &DatabaseConnection, _req: &SearchRequest) -> anyhow::Result<Vec<SearchHit>> {
        Ok(Vec::new())
    }
}

/// KG 检索通道（ADR-067 决策 4）：local/global 关键词 → 实体向量匹配 →
/// 一跳邻接 → kb_chunk_entities 回链 chunk。
///
/// 门禁口径与向量/关键词通道完全一致（kb_id 白名单 + tenant + ready + 非软删）。
/// 失败语义：关键词提取失败 → Ok(vec![])（KG 通道跳过，检索退回双通道）；
/// 表为空自然无命中。score/kg_score = 命中实体的 best cosine 相似度。
pub struct KgRetrievalStage {
    pub rewriter: std::sync::Arc<dyn crate::shared::kb::kg::KgQueryRewriter>,
    pub provider: std::sync::Arc<dyn EmbeddingProvider>,
}

/// 单查询最大命中实体数（含一跳邻接扩展后的总量上限）
const KG_MAX_ENTITIES: usize = 50;
/// 每个查询关键词向量召回的实体数
const KG_PER_KEYWORD_RECALL: usize = 20;

#[async_trait::async_trait]
impl RetrievalStage for KgRetrievalStage {
    fn dim(&self) -> u32 {
        self.provider.dim()
    }

    async fn search(
        &self,
        db: &DatabaseConnection,
        req: &SearchRequest,
    ) -> anyhow::Result<Vec<SearchHit>> {
        if req.kb_ids.is_empty() || req.query.trim().is_empty() {
            return Ok(Vec::new());
        }
        // ① 关键词提取（失败 → 通道跳过，降级零差异）
        let kws = self.rewriter.keywords(&req.query).await?;
        let keywords = kws.all();
        if keywords.is_empty() {
            return Ok(Vec::new());
        }

        // ② 关键词向量化 + 实体向量匹配（dim 选列同向量通道口径）
        let vectors = self.provider.embed(&keywords).await?;
        let dim = self.provider.dim();
        let col = super::embedding::dim_column(dim);
        let dist_expr = if dim == 2048 {
            format!("(e.{col}::halfvec({dim})) <=> ($1)::halfvec({dim})")
        } else {
            format!("e.{col} <=> $1")
        };
        // (entity_id, similarity) 合并去重取 best
        let mut entity_scores: std::collections::HashMap<i64, f64> = std::collections::HashMap::new();
        for qvec in vectors {
            let qvec = pgvector::Vector::from(qvec);
            let sql = format!(
                r#"
                SELECT e.id AS entity_id, 1 - ({dist_expr}) AS sim
                FROM kb_entities e
                WHERE e.deleted_at IS NULL
                  AND e.kb_id = ANY($2)
                  AND e.tenant_id = $3
                  AND e.{col} IS NOT NULL
                ORDER BY {dist_expr}
                LIMIT $4
            "#
            );
            let stmt = sea_orm::Statement::from_sql_and_values(
                db.get_database_backend(),
                sql,
                [
                    qvec.clone().into(),
                    req.kb_ids.clone().into(),
                    req.tenant_id.into(),
                    (KG_PER_KEYWORD_RECALL as i64).into(),
                ],
            );
            let rows = db.query_all_raw(stmt).await?;
            for row in rows {
                let id: i64 = row.try_get_by("entity_id")?;
                let sim: f32 = row.try_get_by("sim")?;
                let sim = sim as f64;
                if sim > entity_scores.get(&id).copied().unwrap_or(0.0) {
                    entity_scores.insert(id, sim);
                }
            }
        }
        if entity_scores.is_empty() {
            return Ok(Vec::new());
        }

        // ③ 一跳邻接扩展（kb_entity_relations 自连接），邻接实体以较低权重并入：
        //    sim_adj = 0.5 × 命中实体 best sim（信息弱于直接命中）
        let entity_ids: Vec<i64> = {
            let mut ids: Vec<i64> = entity_scores.keys().copied().collect();
            ids.sort_unstable();
            ids
        };
        let adj_sql = r#"
            SELECT DISTINCT r.src_entity_id AS eid FROM kb_entity_relations r
            WHERE r.deleted_at IS NULL AND r.kb_id = ANY($1) AND r.tenant_id = $2
              AND r.dst_entity_id = ANY($3)
            UNION
            SELECT DISTINCT r.dst_entity_id FROM kb_entity_relations r
            WHERE r.deleted_at IS NULL AND r.kb_id = ANY($1) AND r.tenant_id = $2
              AND r.src_entity_id = ANY($3)
        "#;
        let adj_rows = db
            .query_all_raw(sea_orm::Statement::from_sql_and_values(
                db.get_database_backend(),
                adj_sql,
                [
                    req.kb_ids.clone().into(),
                    req.tenant_id.into(),
                    entity_ids.clone().into(),
                ],
            ))
            .await?;
        for row in adj_rows {
            let id: i64 = row.try_get_by("eid")?;
            if !entity_scores.contains_key(&id) {
                // 邻接实体 best sim 取其来源实体最大 sim 的一半
                let inherited = entity_scores
                    .values()
                    .copied()
                    .fold(0.0f64, f64::max)
                    * 0.5;
                entity_scores.insert(id, inherited);
            }
        }
        // 截断总量上限（按 sim 降序保留 top）
        let mut ranked: Vec<(i64, f64)> = entity_scores.into_iter().collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        ranked.truncate(KG_MAX_ENTITIES);
        if ranked.is_empty() {
            return Ok(Vec::new());
        }
        let final_ids: Vec<i64> = ranked.iter().map(|(id, _)| *id).collect();

        // ④ 回链 chunk（门禁口径与向量/关键词通道一致）
        let sim_sql = r#"
            SELECT c.id AS chunk_id, c.kb_id, c.document_id, c.seq, c.content,
                   c.heading_path, d.title AS document_title, $4 AS sim
            FROM kb_chunk_entities m
            JOIN kb_chunks c ON c.id = m.chunk_id AND c.deleted_at IS NULL
            JOIN kb_documents d ON d.id = c.document_id
                 AND d.deleted_at IS NULL AND d.status = 'ready' AND d.stale = false
            JOIN kb k ON k.id = c.kb_id AND k.deleted_at IS NULL
            WHERE m.deleted_at IS NULL
              AND m.kb_id = ANY($1)
              AND m.tenant_id = $2
              AND m.entity_id = ANY($3)
        "#;
        let rows = db
            .query_all_raw(sea_orm::Statement::from_sql_and_values(
                db.get_database_backend(),
                sim_sql,
                [
                    req.kb_ids.clone().into(),
                    req.tenant_id.into(),
                    final_ids.clone().into(),
                    0.0f64.into(),
                ],
            ))
            .await?;
        // chunk → best 实体 sim
        let sim_by_entity: std::collections::HashMap<i64, f64> =
            ranked.into_iter().collect();
        // 实体 → chunk 映射（取每个 chunk 的 best sim）
        let map_sql = r#"
            SELECT chunk_id, entity_id FROM kb_chunk_entities
            WHERE deleted_at IS NULL AND kb_id = ANY($1) AND tenant_id = $2
              AND entity_id = ANY($3)
        "#;
        let map_rows = db
            .query_all_raw(sea_orm::Statement::from_sql_and_values(
                db.get_database_backend(),
                map_sql,
                [
                    req.kb_ids.clone().into(),
                    req.tenant_id.into(),
                    final_ids.into(),
                ],
            ))
            .await?;
        let mut best_by_chunk: std::collections::HashMap<i64, f64> =
            std::collections::HashMap::new();
        for row in map_rows {
            let chunk_id: i64 = row.try_get_by("chunk_id")?;
            let entity_id: i64 = row.try_get_by("entity_id")?;
            let sim = sim_by_entity.get(&entity_id).copied().unwrap_or(0.0);
            if sim > best_by_chunk.get(&chunk_id).copied().unwrap_or(0.0) {
                best_by_chunk.insert(chunk_id, sim);
            }
        }

        let mut hits = Vec::with_capacity(rows.len());
        for row in rows {
            let chunk_id: i64 = row.try_get_by("chunk_id")?;
            let Some(&sim) = best_by_chunk.get(&chunk_id) else {
                continue;
            };
            let mut hit = SearchHit::from_row(&row, "sim", Channel::Vector)?;
            // KG 通道分数归 kg_score，不污染 vector_score
            hit.vector_score = None;
            hit.keyword_score = None;
            hit.kg_score = Some(sim);
            hit.score = sim;
            hits.push(hit);
        }
        hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        hits.truncate(req.top_k);
        Ok(hits)
    }
}

// ── QueryResultRow 列取值助手（按列名）──

fn get_col(row: &sea_orm::QueryResult, col: &str) -> anyhow::Result<i64> {
    let v: Option<i64> = row.try_get_by::<_, _>(col)?;
    Ok(v.unwrap_or_default())
}

fn get_col_i32(row: &sea_orm::QueryResult, col: &str) -> anyhow::Result<i32> {
    let v: Option<i32> = row.try_get_by::<_, _>(col)?;
    Ok(v.unwrap_or_default())
}

fn get_col_f64(row: &sea_orm::QueryResult, col: &str) -> anyhow::Result<f64> {
    let v: Option<f64> = row.try_get_by::<_, _>(col)?;
    Ok(v.unwrap_or_default())
}

fn get_col_string(row: &sea_orm::QueryResult, col: &str) -> anyhow::Result<String> {
    let v: Option<String> = row.try_get_by::<_, _>(col)?;
    Ok(v.unwrap_or_default())
}

fn get_col_strings(row: &sea_orm::QueryResult, col: &str) -> anyhow::Result<Vec<String>> {
    let v: Option<Vec<String>> = row.try_get_by::<_, _>(col)?;
    Ok(v.unwrap_or_default())
}
