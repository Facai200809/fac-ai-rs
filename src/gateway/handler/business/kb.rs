//! Knowledge base handler：知识库 / 文档 / agent 关联的管理 API（ADR-064）。
//!
//! 范围：`/kb` 资源组——CRUD、文档上传（JSON 直传 markdown）/进度/重试/删除/重建、
//! agent 关联绑定管理。检索不在此处（门禁检索走 agent 侧 `kb_search` 工具）。
//!
//! 归属作用域（ADR-059）：kb 与文档均以 tenant 为归属，全部查询恒带
//! `tenant_id = auth.tenant_id` 过滤；跨租户访问表现为 404（不暴露存在性）。

// selfcheck:ignore-coverage

use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, Set,
};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::gateway::error::ApiError;
use crate::gateway::handler::endpoint::{Endpoint, NoBody, NoQuery, Req};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::db::{operator, reader};
use crate::shared::models::llm::llm_model::{self, Entity as LlmModelEntity};
use crate::shared::models::llm::llm_provider::{self, Entity as LlmProviderEntity};
use crate::shared::models::kb::agent_kb_binding;
use crate::shared::models::kb::kb_chunk;
use crate::shared::models::kb::kb_document;
use crate::shared::models::kb::kb;
use crate::shared::models::base;
use crate::shared::schema::common::{PaginatedResult, Pagination};
use crate::shared::kb::embedding::KB_EMBEDDING_DIMS;
use crate::shared::schema::kb::{
    KbApiDTO, KbBindingCreateRequest, KbBindingDTO, KbCreateRequest, KbDocumentCreateRequest,
    KbDocumentDTO, KbEmbeddingModelOption, KbHitTestHit, KbHitTestRequest, KbHitTestResponse,
    KbUpdateRequest,
};

/// 一期上传扩展名白名单（markdown）
const ALLOWED_EXTENSIONS: [&str; 2] = ["md", "markdown"];
/// 单文档内容上限（字符数），防误传大文件拖垮流水线
const MAX_CONTENT_CHARS: usize = 2_000_000;

// ── 路由组 ──

/// 知识库资源路由组。
pub fn group() -> Namespace<AppState> {
    Namespace::new("kb", "知识库管理接口", "/kb")
        .endpoint(Endpoint::new(
            "/create",
            "POST",
            "创建知识库",
            |s, r| Box::pin(create_kb(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/list",
            "GET",
            "分页查询知识库列表",
            |s, r| Box::pin(list_kbs(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "GET",
            "查询知识库详情",
            |s, r| Box::pin(get_kb_detail(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "DELETE",
            "删除知识库（软删，级联软删文档与 chunk）",
            |s, r| Box::pin(delete_kb(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "PUT",
            "更新知识库（name / description / embedding_model_id 缺省不更新；换模型后建议对存量文档执行 re-embed 重建）",
            |s, r| Box::pin(update_kb(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/embedding-models",
            "GET",
            "模型库候选 embedding 模型列表（llm_models 中标注了 embedding_dim 的模型）",
            |s, r| Box::pin(embedding_models(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/documents",
            "POST",
            "上传 markdown 文档（入 ingestion 队列，worker 自动解析/切片/向量化）",
            |s, r| Box::pin(upload_document(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/documents",
            "GET",
            "文档列表（含 ingestion 状态与进度）",
            |s, r| Box::pin(list_documents(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/documents/{doc_id}",
            "GET",
            "文档详情（含状态机进度与失败原因）",
            |s, r| Box::pin(get_document_detail(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/documents/{doc_id}",
            "DELETE",
            "删除文档（软删文档与其 chunk，检索侧即刻不可见）",
            |s, r| Box::pin(delete_document(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/documents/{doc_id}/retry",
            "POST",
            "重试失败文档（failed → uploaded，worker 重新入队）",
            |s, r| Box::pin(retry_document(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/documents/{doc_id}/re-embed",
            "POST",
            "标记文档待重建向量（stale=true，worker 复用 chunk 仅补跑 embedding 段）",
            |s, r| Box::pin(request_reembed(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/hit-test",
            "POST",
            "命中测试（管理面：对指定知识库执行混合检索，返回各通道分数明细，ADR-065；不要求 agent 关联）",
            |s, r| Box::pin(hit_test(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/agents",
            "GET",
            "查询关联该知识库的 agent 绑定列表",
            |s, r| Box::pin(list_bindings(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/agents",
            "POST",
            "绑定 agent（enabled 开关控制是否进检索白名单）",
            |s, r| Box::pin(create_binding(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/agents/{agent_id}",
            "DELETE",
            "解绑 agent（解除后该 agent 的 kb_search 白名单即刻收窄）",
            |s, r| Box::pin(delete_binding(s, r)),
        ))
}

// ── 参数 ──

#[derive(Deserialize)]
struct IdPath {
    id: i64,
}

#[derive(Deserialize)]
struct DocPath {
    id: i64,
    doc_id: i64,
}

#[derive(Deserialize)]
struct BindingPath {
    id: i64,
    agent_id: i64,
}

#[derive(Deserialize, IntoParams)]
struct ListQuery {
    #[serde(default)]
    page: Option<u64>,
    #[serde(default)]
    per_page: Option<u64>,
}

// ── 模型转换 ──

fn kb_to_dto(m: &kb::Model) -> KbApiDTO {
    KbApiDTO {
        id: m.id.into(),
        tenant_id: m.tenant_id.into(),
        name: m.name.clone(),
        description: m.description.clone(),
        embedding_model_id: m.embedding_model_id.map(Into::into),
        embedding_dim: m.embedding_dim,
        created_at: m.created_at,
        updated_at: m.updated_at,
    }
}

fn doc_to_dto(m: &kb_document::Model) -> KbDocumentDTO {
    KbDocumentDTO {
        id: m.id.into(),
        kb_id: m.kb_id.into(),
        title: m.title.clone(),
        status: m.status.clone(),
        error: m.error.clone(),
        embedding_model: m.embedding_model.clone(),
        embedding_dim: m.embedding_dim,
        chunk_count: m.chunk_count,
        stale: m.stale,
        created_at: m.created_at,
        updated_at: m.updated_at,
    }
}

fn binding_to_dto(m: &agent_kb_binding::Model) -> KbBindingDTO {
    KbBindingDTO {
        id: m.id.into(),
        agent_id: m.agent_id.into(),
        kb_id: m.kb_id.into(),
        enabled: m.enabled,
        created_at: m.created_at,
    }
}

// ── 归属校验 ──

/// 按 id + tenant 取 kb（跨租户 → 404）
async fn load_kb(state: &AppState, tenant_id: i64, id: i64) -> Result<kb::Model, ApiError> {
    reader::one(
        &state.db,
        kb::Entity::find_by_id(id)
            .filter(kb::Column::TenantId.eq(tenant_id))
            .filter(kb::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("知识库 {id} 不存在")))
}

async fn load_document(
    state: &AppState,
    tenant_id: i64,
    kb_id: i64,
    doc_id: i64,
) -> Result<kb_document::Model, ApiError> {
    // 先验 kb 归属，再取文档（作用域对齐，ADR-059）
    load_kb(state, tenant_id, kb_id).await?;
    reader::one(
        &state.db,
        kb_document::Entity::find_by_id(doc_id)
            .filter(kb_document::Column::TenantId.eq(tenant_id))
            .filter(kb_document::Column::KbId.eq(kb_id))
            .filter(kb_document::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("文档 {doc_id} 不存在")))
}

// ── 知识库 CRUD ──

async fn create_kb(
    state: AppState,
    req: Req<KbCreateRequest, NoQuery>,
) -> Result<KbApiDTO, ApiError> {
    let auth = req.auth()?;
    let body = req.body();
    let name = body.name.trim().to_string();
    if name.is_empty() {
        return Err(ApiError::Validation("name 不能为空".into()));
    }
    if name.chars().count() > 255 {
        return Err(ApiError::Validation("name 超过 255 字符".into()));
    }
    let binding = validate_embedding_model(&state, body.embedding_model_id).await?;
    let (embedding_model_id, embedding_dim) = match binding {
        Some((id, dim)) => (Some(id), dim),
        // 未绑定：维度取 [kb].embedding-dim（内联 provider 场景）
        None => (None, state.kb_default_dim as i32),
    };
    let active = kb::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        name: Set(name),
        description: Set(body.description.clone()),
        embedding_model_id: Set(embedding_model_id),
        embedding_dim: Set(embedding_dim),
        ..Default::default()
    };
    let model = operator::insert(&state.db, active)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    Ok(kb_to_dto(&model))
}

async fn list_kbs(
    state: AppState,
    req: Req<NoBody, ListQuery>,
) -> Result<PaginatedResult<Vec<KbApiDTO>>, ApiError> {
    let auth = req.auth()?;
    let query = req.query();
    let pagination = Pagination::new(query.page.unwrap_or(1), query.per_page.unwrap_or(20));
    let select = kb::Entity::find()
        .filter(kb::Column::TenantId.eq(auth.tenant_id))
        .filter(kb::Column::DeletedAt.is_null())
        .order_by_desc(kb::Column::CreatedAt);
    let total = select.clone().count(&state.db).await?;
    let items = select
        .offset(pagination.offset())
        .limit(pagination.per_page)
        .all(&state.db)
        .await?;
    Ok(PaginatedResult {
        items: items.iter().map(kb_to_dto).collect(),
        total,
        page: pagination.page,
        per_page: pagination.per_page,
        total_pages: if total == 0 { 0 } else { total.div_ceil(pagination.per_page) },
    })
}

async fn get_kb_detail(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<KbApiDTO, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    let model = load_kb(&state, auth.tenant_id, path.id).await?;
    Ok(kb_to_dto(&model))
}

async fn delete_kb(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<KbApiDTO, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    let model = load_kb(&state, auth.tenant_id, path.id).await?;
    let dto = kb_to_dto(&model);

    // 级联软删：chunks → documents → bindings（全部带 tenant 过滤）
    let now = base::now_millis();
    kb_chunk::Entity::update_many()
        .col_expr(kb_chunk::Column::DeletedAt, sea_orm::sea_query::Expr::value(now))
        .filter(kb_chunk::Column::TenantId.eq(auth.tenant_id))
        .filter(kb_chunk::Column::KbId.eq(path.id))
        .filter(kb_chunk::Column::DeletedAt.is_null())
        .exec(&state.db)
        .await?;
    kb_document::Entity::update_many()
        .col_expr(kb_document::Column::DeletedAt, sea_orm::sea_query::Expr::value(now))
        .filter(kb_document::Column::TenantId.eq(auth.tenant_id))
        .filter(kb_document::Column::KbId.eq(path.id))
        .filter(kb_document::Column::DeletedAt.is_null())
        .exec(&state.db)
        .await?;
    agent_kb_binding::Entity::update_many()
        .col_expr(agent_kb_binding::Column::DeletedAt, sea_orm::sea_query::Expr::value(now))
        .filter(agent_kb_binding::Column::TenantId.eq(auth.tenant_id))
        .filter(agent_kb_binding::Column::KbId.eq(path.id))
        .filter(agent_kb_binding::Column::DeletedAt.is_null())
        .exec(&state.db)
        .await?;

    let active: kb::ActiveModel = model.into();
    operator::soft_delete(&state.db, active)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    Ok(dto)
}

/// 更新知识库（PUT /kb/{id}：name / description / embedding_model_id 可选）
async fn update_kb(
    state: AppState,
    req: Req<KbUpdateRequest, NoQuery>,
) -> Result<KbApiDTO, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    let model = load_kb(&state, auth.tenant_id, path.id).await?;
    let body = req.body();
    let binding = validate_embedding_model(&state, body.embedding_model_id).await?;
    let mut active: kb::ActiveModel = model.into();
    let old_dim = active.embedding_dim.clone().unwrap();
    if let Some(v) = &body.name {
        let v = v.trim().to_string();
        if v.is_empty() {
            return Err(ApiError::Validation("name 不能为空".into()));
        }
        active.name = Set(v);
    }
    if let Some(v) = &body.description {
        active.description = Set(Some(v.clone()));
    }
    if body.embedding_model_id.is_some() {
        let (embedding_model_id, embedding_dim) = match binding {
            Some((id, dim)) => (Some(id), dim),
            None => (None, state.kb_default_dim as i32),
        };
        active.embedding_model_id = Set(embedding_model_id);
        active.embedding_dim = Set(embedding_dim);
    }
    let updated = active
        .update(&state.db)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    // 维度变化 → 旧维度向量对新模型无效：标记存量文档 stale，走「重建向量」补跑
    if updated.embedding_dim != old_dim {
        let now = base::now_millis();
        kb_document::Entity::update_many()
            .col_expr(kb_document::Column::Stale, sea_orm::sea_query::Expr::value(true))
            .col_expr(kb_document::Column::UpdatedAt, sea_orm::sea_query::Expr::value(now))
            .filter(kb_document::Column::KbId.eq(updated.id))
            .filter(kb_document::Column::DeletedAt.is_null())
            .filter(kb_document::Column::Status.eq(kb_document::status::READY))
            .exec(&state.db)
            .await
            .map_err(|e| ApiError::Internal(e.into()))?;
    }
    Ok(kb_to_dto(&updated))
}

/// 模型库候选 embedding 模型列表（GET /kb/embedding-models：llm_models ⋈ llm_providers，
/// 仅列出标注了 embedding_dim 的模型，供知识库绑定选择）
async fn embedding_models(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<Vec<KbEmbeddingModelOption>, ApiError> {
    let _ = req.auth()?;
    let models = LlmModelEntity::find()
        .filter(llm_model::Column::DeletedAt.is_null())
        .filter(llm_model::Column::EmbeddingDim.is_not_null())
        .all(&state.db)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    let mut out = Vec::with_capacity(models.len());
    for m in models {
        let provider = LlmProviderEntity::find_by_id(m.provider_id)
            .filter(llm_provider::Column::DeletedAt.is_null())
            .one(&state.db)
            .await
            .map_err(|e| ApiError::Internal(e.into()))?;
        out.push(KbEmbeddingModelOption {
            id: m.id.into(),
            model_name: m.model_name,
            provider_name: provider.map(|p| p.name).unwrap_or_default(),
            embedding_dim: m.embedding_dim,
        });
    }
    Ok(out)
}

/// 校验并解析 embedding 模型绑定，返回 (model_id, 向量维度)。
///
/// None = 清除绑定/不绑定（维度回退 `[kb]` 内联 provider）。
/// 硬约束：模型须存在且标注 embedding_dim ∈ KB_EMBEDDING_DIMS（与向量列/HNSW 一致）。
async fn validate_embedding_model(
    state: &AppState,
    model_id: Option<crate::shared::schema::SnowflakeId>,
) -> Result<Option<(i64, i32)>, ApiError> {
    let Some(id) = model_id else {
        return Ok(None);
    };
    let id64: i64 = id.into();
    let model = LlmModelEntity::find_by_id(id64)
        .filter(llm_model::Column::DeletedAt.is_null())
        .one(&state.db)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?
        .ok_or_else(|| ApiError::Validation(format!("embedding 模型 {id64} 不存在")))?;
    let supported = KB_EMBEDDING_DIMS
        .map(|d| d.to_string())
        .join(" / ");
    match model.embedding_dim.map(|d| d as u32) {
        Some(d) if crate::shared::kb::embedding::is_supported_dim(d) => Ok(Some((id64, d as i32))),
        Some(d) => Err(ApiError::Validation(format!(
            "模型 {model_name} 的 embedding_dim={d} 暂不支持（一期支持 {supported} 维 embedding 模型）",
            model_name = model.model_name
        ))),
        None => Err(ApiError::Validation(format!(
            "模型 {name} 未标注 embedding_dim（请在模型管理页为该模型填写维度 {supported} 之一）",
            name = model.model_name
        ))),
    }
}

// ── 文档管理 ──

async fn upload_document(
    state: AppState,
    req: Req<KbDocumentCreateRequest, NoQuery>,
) -> Result<KbDocumentDTO, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    load_kb(&state, auth.tenant_id, path.id).await?;
    let body = req.body();

    let title = body.title.trim().to_string();
    if title.is_empty() {
        return Err(ApiError::Validation("title 不能为空".into()));
    }
    // 一期仅 markdown（ADR-064 决策 2：解析注册表 fail-fast；此处为 API 侧同口径前置校验）
    let ext = title
        .rsplit('.')
        .next()
        .unwrap_or("md")
        .to_ascii_lowercase();
    if title.contains('.') && !ALLOWED_EXTENSIONS.contains(&ext.as_str()) {
        return Err(ApiError::Validation(format!(
            "一期仅支持 markdown 文档（.{ext} 不在支持范围）"
        )));
    }
    if body.content.is_empty() {
        return Err(ApiError::Validation("content 不能为空".into()));
    }
    if body.content.chars().count() > MAX_CONTENT_CHARS {
        return Err(ApiError::Validation(format!(
            "文档内容超过上限 {} 字符",
            MAX_CONTENT_CHARS
        )));
    }

    let active = kb_document::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        kb_id: Set(path.id),
        title: Set(title),
        content: Set(body.content.clone()),
        status: Set(kb_document::status::UPLOADED.to_string()),
        stale: Set(false),
        chunk_count: Set(0),
        ..Default::default()
    };
    let model = operator::insert(&state.db, active)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    Ok(doc_to_dto(&model))
}

async fn list_documents(
    state: AppState,
    req: Req<NoBody, ListQuery>,
) -> Result<PaginatedResult<Vec<KbDocumentDTO>>, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    load_kb(&state, auth.tenant_id, path.id).await?;
    let query = req.query();
    let pagination = Pagination::new(query.page.unwrap_or(1), query.per_page.unwrap_or(20));
    let select = kb_document::Entity::find()
        .filter(kb_document::Column::TenantId.eq(auth.tenant_id))
        .filter(kb_document::Column::KbId.eq(path.id))
        .filter(kb_document::Column::DeletedAt.is_null())
        .order_by_desc(kb_document::Column::CreatedAt);
    let total = select.clone().count(&state.db).await?;
    let items = select
        .offset(pagination.offset())
        .limit(pagination.per_page)
        .all(&state.db)
        .await?;
    Ok(PaginatedResult {
        items: items.iter().map(doc_to_dto).collect(),
        total,
        page: pagination.page,
        per_page: pagination.per_page,
        total_pages: if total == 0 { 0 } else { total.div_ceil(pagination.per_page) },
    })
}

async fn get_document_detail(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<KbDocumentDTO, ApiError> {
    let auth = req.auth()?;
    let path: DocPath = req.path()?;
    let model = load_document(&state, auth.tenant_id, path.id, path.doc_id).await?;
    Ok(doc_to_dto(&model))
}

async fn delete_document(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<KbDocumentDTO, ApiError> {
    let auth = req.auth()?;
    let path: DocPath = req.path()?;
    let model = load_document(&state, auth.tenant_id, path.id, path.doc_id).await?;
    let dto = doc_to_dto(&model);
    let now = base::now_millis();

    kb_chunk::Entity::update_many()
        .col_expr(kb_chunk::Column::DeletedAt, sea_orm::sea_query::Expr::value(now))
        .filter(kb_chunk::Column::TenantId.eq(auth.tenant_id))
        .filter(kb_chunk::Column::DocumentId.eq(path.doc_id))
        .filter(kb_chunk::Column::DeletedAt.is_null())
        .exec(&state.db)
        .await?;

    let active: kb_document::ActiveModel = model.into();
    operator::soft_delete(&state.db, active)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    Ok(dto)
}

async fn retry_document(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<KbDocumentDTO, ApiError> {
    let auth = req.auth()?;
    let path: DocPath = req.path()?;
    let model = load_document(&state, auth.tenant_id, path.id, path.doc_id).await?;
    if model.status != kb_document::status::FAILED {
        return Err(ApiError::Validation(
            "仅 failed 状态的文档可重试".into(),
        ));
    }
    let mut active: kb_document::ActiveModel = model.into();
    active.status = Set(kb_document::status::UPLOADED.to_string());
    active.error = Set(None);
    let updated = active
        .update(&state.db)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    Ok(doc_to_dto(&updated))
}

async fn request_reembed(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<KbDocumentDTO, ApiError> {
    let auth = req.auth()?;
    let path: DocPath = req.path()?;
    let model = load_document(&state, auth.tenant_id, path.id, path.doc_id).await?;
    if model.status != kb_document::status::READY {
        return Err(ApiError::Validation(
            "仅 ready 状态的文档可请求重建向量".into(),
        ));
    }
    let mut active: kb_document::ActiveModel = model.into();
    active.stale = Set(true);
    let updated = active
        .update(&state.db)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    Ok(doc_to_dto(&updated))
}

// ── agent 关联 ──

/// 命中测试（ADR-065 决策 4）：管理面混合检索，返回各通道分数明细。
///
/// 属知识库管理能力（调参/演示/评测对账），不做 agent 绑定校验；
/// tenant 归属校验与其他 /kb 端点同口径（跨租户 404）。
/// `[kb]` 段缺失或 embedding 均不可用时向量通道降级，仅关键词通道。
async fn hit_test(
    state: AppState,
    req: Req<KbHitTestRequest, NoQuery>,
) -> Result<KbHitTestResponse, ApiError> {
    use crate::shared::kb::embedding::from_config;
    use crate::shared::kb::service::build_service;

    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    let body = req.body();
    let kb = load_kb(&state, auth.tenant_id, path.id).await?;

    let query = body.query.trim().to_string();
    if query.is_empty() {
        return Err(ApiError::Validation("query 不能为空".into()));
    }
    let top_k = body.top_k.unwrap_or(5).clamp(1, 50);
    let kb_cfg = state.kb_cfg.clone().ok_or_else(|| {
        ApiError::Validation("未配置 [kb] 配置段，命中测试不可用".into())
    })?;
    // 内联 provider 仅作向量通道回退（未绑定模型库模型的知识库）；构造失败 → 仅关键词通道
    let provider = from_config(&kb_cfg).ok();
    if provider.is_none() {
        tracing::warn!("hit-test 内联 embedding provider 构造失败，仅关键词通道");
    }
    // 管理面不持 RSA 私钥（ADR-033「能写不能读」）：绑定模型库模型的知识库在 hit-test
    // 中无法解密 api-key，向量通道降级仅关键词通道（warn）；agent 侧 kb_search 不受影响。
    let private_key_pem: Option<String> = None;
    let recall_n = kb_cfg.recall_n.max(top_k).max(10);
    let service = match provider {
        Some(p) => build_service(state.db.clone(), p, kb_cfg, private_key_pem),
        None => crate::shared::kb::service::build_service_with_stage(
            state.db.clone(),
            std::sync::Arc::new(crate::shared::kb::retrieval::NullRetrievalStage),
            kb_cfg,
            private_key_pem,
        ),
    }
    .map_err(|e| ApiError::Internal(e.into()))?;
    let hits = service
        .hybrid_search_kb(&kb, auth.tenant_id, &query, recall_n, top_k)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    Ok(KbHitTestResponse {
        kb_id: kb.id.into(),
        hits: hits
            .into_iter()
            .map(|h| KbHitTestHit {
                document_id: h.document_id.into(),
                chunk_id: h.chunk_id.into(),
                seq: h.seq,
                document_title: h.document_title,
                heading_path: h.heading_path,
                content: h.content,
                vector_score: h.vector_score,
                keyword_score: h.keyword_score,
                fused_score: h.fused_score,
                rerank_score: h.rerank_score,
                kg_score: h.kg_score,
                score: h.score,
            })
            .collect(),
    })
}

async fn list_bindings(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<Vec<KbBindingDTO>, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    load_kb(&state, auth.tenant_id, path.id).await?;
    let items = agent_kb_binding::Entity::find()
        .filter(agent_kb_binding::Column::TenantId.eq(auth.tenant_id))
        .filter(agent_kb_binding::Column::KbId.eq(path.id))
        .filter(agent_kb_binding::Column::DeletedAt.is_null())
        .order_by_desc(agent_kb_binding::Column::CreatedAt)
        .all(&state.db)
        .await?;
    Ok(items.iter().map(binding_to_dto).collect())
}

async fn create_binding(
    state: AppState,
    req: Req<KbBindingCreateRequest, NoQuery>,
) -> Result<KbBindingDTO, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    load_kb(&state, auth.tenant_id, path.id).await?;
    let body = req.body();

    // 幂等：同 (tenant, kb, agent) 已有未删 binding 则更新 enabled
    let existing = reader::one(
        &state.db,
        agent_kb_binding::Entity::find()
            .filter(agent_kb_binding::Column::TenantId.eq(auth.tenant_id))
            .filter(agent_kb_binding::Column::KbId.eq(path.id))
            .filter(agent_kb_binding::Column::AgentId.eq(i64::from(body.agent_id)))
            .filter(agent_kb_binding::Column::DeletedAt.is_null()),
    )
    .await
    .map_err(|e| ApiError::Internal(e.into()))?;
    match existing {
        Some(m) => {
            let mut active: agent_kb_binding::ActiveModel = m.into();
            active.enabled = Set(body.enabled);
            let updated = active
                .update(&state.db)
                .await
                .map_err(|e| ApiError::Internal(e.into()))?;
            Ok(binding_to_dto(&updated))
        }
        None => {
            let active = agent_kb_binding::ActiveModel {
                tenant_id: Set(auth.tenant_id),
                kb_id: Set(path.id),
                agent_id: Set(i64::from(body.agent_id)),
                enabled: Set(body.enabled),
                ..Default::default()
            };
            let model = operator::insert(&state.db, active)
                .await
                .map_err(|e| ApiError::Internal(e.into()))?;
            Ok(binding_to_dto(&model))
        }
    }
}

async fn delete_binding(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<KbBindingDTO, ApiError> {
    let auth = req.auth()?;
    let path: BindingPath = req.path()?;
    load_kb(&state, auth.tenant_id, path.id).await?;
    let model = reader::one(
        &state.db,
        agent_kb_binding::Entity::find()
            .filter(agent_kb_binding::Column::TenantId.eq(auth.tenant_id))
            .filter(agent_kb_binding::Column::KbId.eq(path.id))
            .filter(agent_kb_binding::Column::AgentId.eq(path.agent_id))
            .filter(agent_kb_binding::Column::DeletedAt.is_null()),
    )
    .await
    .map_err(ApiError::Internal)?
    .ok_or_else(|| ApiError::NotFound("绑定关系不存在".into()))?;
    let dto = binding_to_dto(&model);
    let active: agent_kb_binding::ActiveModel = model.into();
    operator::soft_delete(&state.db, active)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    Ok(dto)
}
