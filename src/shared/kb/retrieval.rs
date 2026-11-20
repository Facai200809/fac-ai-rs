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

/// 检索命中（引用溯源最小集）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchHit {
    pub kb_id: i64,
    pub document_id: i64,
    pub chunk_id: i64,
    pub seq: i32,
    pub content: String,
    pub heading_path: Vec<String>,
    pub document_title: String,
    /// cosine 相似度（1 - 距离），越大越相关
    pub score: f64,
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
            hits.push(SearchHit {
                kb_id: get_col(&row, "kb_id")?,
                document_id: get_col(&row, "document_id")?,
                chunk_id: get_col(&row, "chunk_id")?,
                seq: get_col_i32(&row, "seq")?,
                content: get_col_string(&row, "content")?,
                heading_path: get_col_strings(&row, "heading_path")?,
                document_title: get_col_string(&row, "document_title")?,
                score: get_col_f64(&row, "score")?,
            });
        }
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
