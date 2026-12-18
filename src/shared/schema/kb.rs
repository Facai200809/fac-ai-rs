//! 知识库 API DTO（ADR-064）。

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::shared::schema::SnowflakeId;

/// 知识库 DTO
#[derive(Serialize, Deserialize, ToSchema, Debug, Clone)]
pub struct KbApiDTO {
    pub id: SnowflakeId,
    pub tenant_id: SnowflakeId,
    pub name: String,
    pub description: Option<String>,
    /// 绑定的 embedding 模型（模型库 llm_models.id；None = 用 [kb] 配置内联 provider）
    #[serde(default)]
    pub embedding_model_id: Option<SnowflakeId>,
    /// 向量维度（一期支持 1024 / 2048；决定 kb_chunks 向量写入/检索列）
    #[serde(default)]
    pub embedding_dim: i32,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 创建知识库请求
#[derive(Deserialize, ToSchema, Debug)]
pub struct KbCreateRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// embedding 模型（模型库 llm_models.id，可空 = 用 [kb] 配置内联 provider）
    #[serde(default)]
    pub embedding_model_id: Option<SnowflakeId>,
}

/// 更新知识库请求体（全字段可选）
#[derive(Deserialize, ToSchema, Debug, Default)]
pub struct KbUpdateRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub embedding_model_id: Option<SnowflakeId>,
}

/// 模型库候选 embedding 模型项（GET /kb/embedding-models）
#[derive(Serialize, Deserialize, ToSchema, Debug, Clone)]
pub struct KbEmbeddingModelOption {
    pub id: SnowflakeId,
    pub model_name: String,
    pub provider_name: String,
    /// 向量维度（一期要求 = 1024）
    pub embedding_dim: Option<i32>,
}

/// 上传文档请求（一期 markdown；JSON 直传内容，前端读文件后 POST）
#[derive(Deserialize, ToSchema, Debug)]
pub struct KbDocumentCreateRequest {
    pub title: String,
    /// markdown 文本内容
    pub content: String,
}

/// 文档 DTO（含 ingestion 进度）
#[derive(Serialize, Deserialize, ToSchema, Debug, Clone)]
pub struct KbDocumentDTO {
    pub id: SnowflakeId,
    pub kb_id: SnowflakeId,
    pub title: String,
    /// uploaded / parsing / chunking / embedding / ready / failed
    pub status: String,
    pub error: Option<String>,
    pub embedding_model: Option<String>,
    pub embedding_dim: Option<i32>,
    pub chunk_count: i32,
    /// embedding 模型变更待重建
    pub stale: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// agent↔知识库关联 DTO
#[derive(Serialize, Deserialize, ToSchema, Debug, Clone)]
pub struct KbBindingDTO {
    pub id: SnowflakeId,
    pub agent_id: SnowflakeId,
    pub kb_id: SnowflakeId,
    pub enabled: bool,
    pub created_at: i64,
}

/// 创建/更新关联请求
#[derive(Deserialize, ToSchema, Debug)]
pub struct KbBindingCreateRequest {
    pub agent_id: SnowflakeId,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

// ── 命中测试（ADR-065 决策 4：管理面，POST /kb/{id}/hit-test）──

/// 命中测试请求（管理面调参/演示，不经 agent 绑定门禁）
#[derive(Deserialize, ToSchema, Debug)]
pub struct KbHitTestRequest {
    pub query: String,
    /// 返回条数（缺省 5，最大 50）
    #[serde(default)]
    pub top_k: Option<usize>,
}

/// 命中测试单条结果（附各通道分数明细）
#[derive(Serialize, Deserialize, ToSchema, Debug, Clone)]
pub struct KbHitTestHit {
    pub document_id: SnowflakeId,
    pub chunk_id: SnowflakeId,
    pub seq: i32,
    pub document_title: String,
    pub heading_path: Vec<String>,
    pub content: String,
    /// 向量通道 cosine 相似度（未命中该通道为 null）
    #[serde(default)]
    pub vector_score: Option<f64>,
    /// 关键词通道 ts_rank_cd（未命中该通道为 null）
    #[serde(default)]
    pub keyword_score: Option<f64>,
    /// RRF 融合分
    #[serde(default)]
    pub fused_score: Option<f64>,
    /// rerank 相关性分（未启用/未命中为 null）
    #[serde(default)]
    pub rerank_score: Option<f64>,
    /// KG 通道命中分（ADR-067，未启用/未命中为 null）
    #[serde(default)]
    pub kg_score: Option<f64>,
    /// 最终排序分（融合=rerank 后），越大越相关
    pub score: f64,
}

/// 命中测试响应
#[derive(Serialize, Deserialize, ToSchema, Debug)]
pub struct KbHitTestResponse {
    pub kb_id: SnowflakeId,
    pub hits: Vec<KbHitTestHit>,
}
