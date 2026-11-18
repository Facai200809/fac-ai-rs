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
    async fn search(&self, db: &DatabaseConnection, req: &SearchRequest) -> anyhow::Result<Vec<SearchHit>>;
}

/// 一期唯一实现：纯向量检索（pgvector HNSW cosine）。
pub struct VectorRetrievalStage {
    pub provider: std::sync::Arc<dyn EmbeddingProvider>,
}

#[async_trait::async_trait]
impl RetrievalStage for VectorRetrievalStage {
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

        // 门禁第 3 层（存储层隔离）：白名单 + 租户过滤硬编码在 SQL，
        // 并只检索 ready 且未 stale 的文档、已向量化且未软删的 chunk。
        let sql = r#"
            SELECT c.id AS chunk_id, c.kb_id, c.document_id, c.seq, c.content,
                   c.heading_path, d.title AS document_title,
                   1 - (c.embedding <=> $1) AS score
            FROM kb_chunks c
            JOIN kb_documents d ON d.id = c.document_id
            WHERE c.deleted_at IS NULL
              AND d.deleted_at IS NULL
              AND c.tenant_id = $2
              AND c.kb_id = ANY($3)
              AND c.embedding IS NOT NULL
              AND d.status = 'ready'
              AND d.stale = false
            ORDER BY c.embedding <=> $1
            LIMIT $4
        "#;
        let stmt = Statement::from_sql_and_values(
            db.get_database_backend(),
            sql,
            [qvec.into(), req.tenant_id.into(), req.kb_ids.clone().into(), (req.top_k as i64).into()],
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
