//! LLM provider / model 超管资源管理与登录用户精简模型列表（plan 24 步骤 7/8，ADR-033）。
//!
//! ## 超管写侧（/llm 前缀，仅 SuperAdmin，中间件 `SUPER_ADMIN_PATHS` 管控）
//! - `llm_providers` / `llm_models` 的 CRUD
//! - provider 创建 / 更新时用 [`AppState::llm_pubkey_pem`]（gateway 持公钥）对 api-key 加密后落库，
//!   密文绝不回显；gateway 进程不加载私钥，故「能写不能读」硬隔离。
//! - `POST /llm/models/{id}/default`：事务先清后置，保证全局唯一默认兜底模型。
//!
//! ## 登录用户列表（/models，独立路由，不走 /llm 超管前缀）
//! - 仅返回 `model_id / model_name / provider_name` 三字段，供前端模型选择控件。

// selfcheck:ignore-coverage
// handler 依赖活体 DB 与请求构造（Endpoint 集成层），纯逻辑有限；CRUD/事务/三字段联表
// 由集成测试覆盖（integration/mod.rs 登记）。缺 HTTP handler 层单测，避免无效 mock。

use std::collections::HashMap;

use axum::extract::State;
use axum::Json;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect, Set,
    TransactionTrait, sea_query::Expr,
};
use serde::Deserialize;

use crate::gateway::error::ApiError;
use crate::gateway::handler::endpoint::{Endpoint, NoBody, NoQuery, Req};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::auth;
use crate::shared::db::operator;
use crate::shared::models::llm::llm_model::{self, Entity as Model};
use crate::shared::models::llm::llm_provider::{self, Entity as Provider};
use crate::shared::schema::common::{PaginatedResult, Pagination};
use crate::shared::schema::llm::{
    CreateModelRequest, CreateProviderRequest, ModelMeta, ModelOption, ProviderMeta,
    UpdateModelRequest, UpdateProviderRequest,
};

/// 分页列表查询参数（page / per_page）。
#[derive(Deserialize, utoipa::IntoParams)]
struct ListQuery {
    #[serde(default)]
    page: Option<u64>,
    #[serde(default)]
    per_page: Option<u64>,
}

/// provider / model 超管资源路由组（/llm 前缀，仅超管）。
pub fn group() -> Namespace<AppState> {
    Namespace::new("llm", "LLM 资源管理接口（超管）", "/llm")
        .endpoint(Endpoint::new(
            "/providers",
            "POST",
            "创建 LLM 提供方（公钥加密 api-key 落库）",
            |s, r| Box::pin(create_provider(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/providers",
            "GET",
            "分页查询 LLM 提供方列表",
            |s, r| Box::pin(list_providers(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/providers/{id}",
            "GET",
            "查询单个 LLM 提供方详情",
            |s, r| Box::pin(get_provider(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/providers/{id}",
            "PUT",
            "更新 LLM 提供方（可选重加密 api-key）",
            |s, r| Box::pin(update_provider(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/providers/{id}",
            "DELETE",
            "删除 LLM 提供方（软删；需先处理其模型）",
            |s, r| Box::pin(delete_provider(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/models",
            "POST",
            "创建 LLM 模型（关联 provider_id）",
            |s, r| Box::pin(create_model(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/models",
            "GET",
            "分页查询 LLM 模型列表",
            |s, r| Box::pin(list_models(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/models/{id}",
            "GET",
            "查询单个 LLM 模型详情",
            |s, r| Box::pin(get_model(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/models/{id}",
            "PUT",
            "更新 LLM 模型",
            |s, r| Box::pin(update_model(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/models/{id}",
            "DELETE",
            "删除 LLM 模型（软删）",
            |s, r| Box::pin(delete_model(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/models/{id}/default",
            "POST",
            "设为全局默认兜底模型（事务先清后置）",
            |s, r| Box::pin(set_default_model(s, r)),
        ))
}

/// 路径参数 {id}（provider / model 通用）。
#[derive(Deserialize)]
struct IdPath {
    id: i64,
}

// ── Provider 端点 ──

/// POST /llm/providers：创建提供方，用网关公钥加密 api-key 后落库（ADR-033「能写不能读」）。
async fn create_provider(
    state: AppState,
    req: Req<CreateProviderRequest, NoQuery>,
) -> Result<ProviderMeta, ApiError> {
    let auth = req.auth()?;
    let body = req.body();
    let cipher = encrypt_api_key(&state, &body.api_key)?;
    let active = llm_provider::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        name: Set(body.name.clone()),
        base_url: Set(body.base_url.clone()),
        provider: Set(body.provider.clone()),
        api_key_ciphertext: Set(cipher),
        ..Default::default()
    };
    let model = operator::insert(&state.db, active).await?;
    Ok(ProviderMeta::from(model))
}

/// GET /llm/providers：分页查询提供方列表（不区分租户，超管全量可见）。
async fn list_providers(
    state: AppState,
    req: Req<NoBody, ListQuery>,
) -> Result<PaginatedResult<Vec<ProviderMeta>>, ApiError> {
    let _ = req.auth()?;
    let pagination = Pagination::new(req.query().page.unwrap_or(1), req.query().per_page.unwrap_or(20));
    let select = Provider::find().filter(llm_provider::Column::DeletedAt.is_null());
    let total = select.clone().count(&state.db).await?;
    let items = select
        .offset(pagination.offset())
        .limit(pagination.per_page)
        .all(&state.db)
        .await?;
    Ok(PaginatedResult {
        items: items.into_iter().map(ProviderMeta::from).collect(),
        total,
        page: pagination.page,
        per_page: pagination.per_page,
        total_pages: total.div_ceil(pagination.per_page),
    })
}

/// GET /llm/providers/{id}：查询单个提供方详情。
async fn get_provider(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<ProviderMeta, ApiError> {
    let _ = req.auth()?;
    let path: IdPath = req.path()?;
    let model = Provider::find_by_id(path.id)
        .filter(llm_provider::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("provider {} 不存在", path.id)))?;
    Ok(ProviderMeta::from(model))
}

/// PUT /llm/providers/{id}：更新提供方；提供 `api_key` 时重新加密落库，否则保留原密文。
async fn update_provider(
    state: AppState,
    req: Req<UpdateProviderRequest, NoQuery>,
) -> Result<ProviderMeta, ApiError> {
    let _ = req.auth()?;
    let path: IdPath = req.path()?;
    let body = req.body();
    let model = Provider::find_by_id(path.id)
        .filter(llm_provider::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("provider {} 不存在", path.id)))?;
    let mut active: llm_provider::ActiveModel = model.into();
    if let Some(v) = &body.name {
        active.name = Set(v.clone());
    }
    if let Some(v) = &body.base_url {
        active.base_url = Set(v.clone());
    }
    if let Some(v) = &body.provider {
        active.provider = Set(v.clone());
    }
    if let Some(ak) = &body.api_key {
        active.api_key_ciphertext = Set(encrypt_api_key(&state, ak)?);
    }
    let model = operator::update(&state.db, active).await?;
    Ok(ProviderMeta::from(model))
}

/// DELETE /llm/providers/{id}：软删提供方。
async fn delete_provider(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<ProviderMeta, ApiError> {
    let _ = req.auth()?;
    let path: IdPath = req.path()?;
    let model = Provider::find_by_id(path.id)
        .filter(llm_provider::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("provider {} 不存在", path.id)))?;
    let dto = ProviderMeta::from(model.clone());
    let active: llm_provider::ActiveModel = model.into();
    operator::soft_delete(&state.db, active).await?;
    Ok(dto)
}

// ── Model 端点 ──

/// POST /llm/models：创建模型（校验 provider 存在）。
async fn create_model(
    state: AppState,
    req: Req<CreateModelRequest, NoQuery>,
) -> Result<ModelMeta, ApiError> {
    let auth = req.auth()?;
    let body = req.body();
    ensure_provider(&state, body.provider_id.into()).await?;
    if let Some(d) = body.embedding_dim {
        if !crate::shared::kb::embedding::is_supported_dim(d as u32) {
            return Err(ApiError::Validation(format!(
                "embedding 维度 {d} 暂不支持（知识库一期支持 {} 维）",
                crate::shared::kb::embedding::KB_EMBEDDING_DIMS
                    .map(|x| x.to_string())
                    .join(" / ")
            )));
        }
    }
    let active = llm_model::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        model_name: Set(body.model_name.clone()),
        provider_id: Set(body.provider_id.into()),
        is_default: Set(false),
        input_price: Set(body.input_price.max(0.0)),
        output_price: Set(body.output_price.max(0.0)),
        embedding_dim: Set(body.embedding_dim),
        ..Default::default()
    };
    let model = operator::insert(&state.db, active).await?;
    Ok(ModelMeta::from(model))
}

/// GET /llm/models：分页查询模型列表。
async fn list_models(
    state: AppState,
    req: Req<NoBody, ListQuery>,
) -> Result<PaginatedResult<Vec<ModelMeta>>, ApiError> {
    let _ = req.auth()?;
    let pagination = Pagination::new(req.query().page.unwrap_or(1), req.query().per_page.unwrap_or(20));
    let select = Model::find().filter(llm_model::Column::DeletedAt.is_null());
    let total = select.clone().count(&state.db).await?;
    let items = select
        .offset(pagination.offset())
        .limit(pagination.per_page)
        .all(&state.db)
        .await?;
    Ok(PaginatedResult {
        items: items.into_iter().map(ModelMeta::from).collect(),
        total,
        page: pagination.page,
        per_page: pagination.per_page,
        total_pages: total.div_ceil(pagination.per_page),
    })
}

/// GET /llm/models/{id}：查询单个模型详情。
async fn get_model(state: AppState, req: Req<NoBody, NoQuery>) -> Result<ModelMeta, ApiError> {
    let _ = req.auth()?;
    let path: IdPath = req.path()?;
    let model = Model::find_by_id(path.id)
        .filter(llm_model::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("model {} 不存在", path.id)))?;
    Ok(ModelMeta::from(model))
}

/// PUT /llm/models/{id}：更新模型（可选改 provider / 名称）。
async fn update_model(
    state: AppState,
    req: Req<UpdateModelRequest, NoQuery>,
) -> Result<ModelMeta, ApiError> {
    let _ = req.auth()?;
    let path: IdPath = req.path()?;
    let body = req.body();
    let model = Model::find_by_id(path.id)
        .filter(llm_model::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("model {} 不存在", path.id)))?;
    if let Some(pid) = body.provider_id {
        ensure_provider(&state, pid.into()).await?;
    }
    let mut active: llm_model::ActiveModel = model.into();
    if let Some(v) = &body.model_name {
        active.model_name = Set(v.clone());
    }
    if let Some(pid) = body.provider_id {
        active.provider_id = Set(pid.into());
    }
    if let Some(v) = body.input_price {
        active.input_price = Set(v.max(0.0));
    }
    if let Some(v) = body.output_price {
        active.output_price = Set(v.max(0.0));
    }
    if let Some(v) = body.embedding_dim {
        if !crate::shared::kb::embedding::is_supported_dim(v as u32) {
            return Err(ApiError::Validation(format!(
                "embedding 维度 {v} 暂不支持（知识库一期支持 {} 维）",
                crate::shared::kb::embedding::KB_EMBEDDING_DIMS
                    .map(|x| x.to_string())
                    .join(" / ")
            )));
        }
        active.embedding_dim = Set(Some(v));
    }
    let model = operator::update(&state.db, active).await?;
    Ok(ModelMeta::from(model))
}

/// DELETE /llm/models/{id}：软删模型。
async fn delete_model(state: AppState, req: Req<NoBody, NoQuery>) -> Result<ModelMeta, ApiError> {
    let _ = req.auth()?;
    let path: IdPath = req.path()?;
    let model = Model::find_by_id(path.id)
        .filter(llm_model::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("model {} 不存在", path.id)))?;
    let dto = ModelMeta::from(model.clone());
    let active: llm_model::ActiveModel = model.into();
    operator::soft_delete(&state.db, active).await?;
    Ok(dto)
}

/// POST /llm/models/{id}/default：设为全局默认兜底模型（同一事务先全 false 再置单条 true，
/// 保证唯一默认；ADR-033 决策 6）。
async fn set_default_model(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<ModelMeta, ApiError> {
    let _ = req.auth()?;
    let path: IdPath = req.path()?;

    let tx = state.db.begin().await?;
    // 先全量清空默认标记
    llm_model::Entity::update_many()
        .col_expr(llm_model::Column::IsDefault, Expr::value(false))
        .filter(llm_model::Column::DeletedAt.is_null())
        .exec(&tx)
        .await?;
    // 再置目标为默认（不存在则整体回滚）
    let model = Model::find_by_id(path.id)
        .filter(llm_model::Column::DeletedAt.is_null())
        .one(&tx)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("model {} 不存在", path.id)))?;
    let mut active: llm_model::ActiveModel = model.into();
    active.is_default = Set(true);
    let model = active.update(&tx).await?;
    tx.commit().await?;
    Ok(ModelMeta::from(model))
}

/// GET /models：登录用户可见的精简模型列表（三字段，ADR-033 决策 4）。
///
/// 独立 axum handler（不走 /llm 超管前缀，避免最小暴露被超管白名单误挡）；
/// 仅联查非软删 model/provider，返回 `model_id / model_name / provider_name` 三字段。
pub async fn list_model_options(
    State(state): State<AppState>,
) -> Result<Json<Vec<ModelOption>>, ApiError> {
    let rows = llm_model::Entity::find()
        .filter(llm_model::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    // provider_id → provider.name 映射
    let mut provider_names: HashMap<i64, String> = Default::default();
    for p in Provider::find()
        .filter(llm_provider::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?
    {
        provider_names.insert(p.id, p.name);
    }
    let options = rows
        .into_iter()
        .filter_map(|m| {
            provider_names.get(&m.provider_id).map(|name| ModelOption {
                model_id: m.id.into(),
                model_name: m.model_name,
                provider_name: name.clone(),
            })
        })
        .collect();
    Ok(Json(options))
}

// ── 辅助 ──

/// 用网关公钥对 api-key 明文加密（缺公钥明确报错；gateway 不持私钥故「能写不能读」）。
fn encrypt_api_key(state: &AppState, plain: &str) -> Result<String, ApiError> {
    let pub_pem = state.llm_pubkey_pem.as_deref().ok_or_else(|| {
        ApiError::Validation("网关未配置 [llm] public-key-pem，无法加密 api-key".into())
    })?;
    auth::rsa_encrypt_public(plain, pub_pem).map_err(ApiError::Internal)
}

/// 校验 provider 存在且未软删（创建/更新 model 前置，保证不悬挂，ADR-033 决策 7）。
async fn ensure_provider(state: &AppState, provider_id: i64) -> Result<(), ApiError> {
    let exists = Provider::find_by_id(provider_id)
        .filter(llm_provider::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .is_some();
    if !exists {
        return Err(ApiError::Validation(format!(
            "provider {provider_id} 不存在或已删除，无法关联"
        )));
    }
    Ok(())
}