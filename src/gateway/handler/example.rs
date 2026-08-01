//! Handler 示例：以 Tenant（租户）为资源，演示 CRUD + OpenAPI 自动文档。
//!
//! 本文件是**模式参考**，照着写其他资源 handler 即可。展示：
//! 1. `#[utoipa::path]` 注解 handler → 自动生成 OpenAPI 文档
//! 2. `shared::db` 的 reader / operator 操作数据库（泛型 CRUD）
//! 3. Entity Model ↔ schema DTO 转换
//! 4. `#[derive(OpenApi)]` 收集所有接口 → 生成 Swagger UI

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use sea_orm::{EntityTrait, Set};
use serde::Deserialize;
use utoipa::{OpenApi, ToSchema};

use crate::shared::db::{operator, reader};
use crate::shared::models::base;
use crate::shared::models::system::tenant;
use crate::shared::schema::common::{PaginatedResult, Pagination};
use crate::shared::schema::system::Tenant;

// ── 应用状态 ──

/// Gateway 共享状态（实际使用时从 `gateway::run` 注入）
#[derive(Clone)]
pub struct AppState {
    pub db: sea_orm::DatabaseConnection,
}

// ── 请求 / 响应 DTO（gateway 层专用，带 utoipa ToSchema）──

/// 创建租户请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateTenantRequest {
    pub name: String,
    pub status: String,
}

/// 更新租户请求（所有字段可选）
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateTenantRequest {
    pub name: Option<String>,
    pub status: Option<String>,
}

/// 分页查询参数
#[derive(Debug, Deserialize, ToSchema)]
pub struct TenantListQuery {
    #[serde(default = "default_page")]
    pub page: u64,
    #[serde(default = "default_per_page")]
    pub per_page: u64,
}

fn default_page() -> u64 {
    1
}
fn default_per_page() -> u64 {
    20
}

// ── OpenAPI 文档定义 ──

/// 收集所有 handler 的 `#[utoipa::path]` 注解，生成 OpenAPI 规范。
///
/// 使用方式（在 `gateway::run` 中）：
/// ```ignore
/// let openapi = ApiDoc::openapi();
/// // swagger feature 下挂载 SwaggerUi：
/// // use utoipa_swagger_ui::SwaggerUi;
/// // let app = Router::new()
/// //     .merge(SwaggerUi::new("/swagger-ui/{_:.*}").url("/api-docs/openapi.json", openapi))
/// //     .merge(tenant_router())
/// //     .with_state(app_state);
/// ```
#[derive(OpenApi)]
#[openapi(
    paths(
        create_tenant,
        get_tenant,
        list_tenants,
        update_tenant,
        delete_tenant,
    ),
    components(schemas(
        CreateTenantRequest,
        UpdateTenantRequest,
        TenantListQuery,
        Tenant,
    )),
    tags((name = "tenant", description = "租户管理接口")),
)]
pub struct ApiDoc;

// ── CRUD Handlers ──

/// 创建租户
#[utoipa::path(
    post,
    path = "/api/tenants",
    request_body = CreateTenantRequest,
    responses(
        (status = 201, description = "创建成功", body = Tenant),
        (status = 500, description = "服务器内部错误"),
    ),
    tag = "tenant",
)]
pub async fn create_tenant(
    State(state): State<AppState>,
    Json(req): Json<CreateTenantRequest>,
) -> Response {
    let active = tenant::ActiveModel {
        id: Set(base::next_id()),
        name: Set(req.name),
        status: Set(req.status),
        ..Default::default()
    };

    match operator::insert(&state.db, active).await {
        Ok(model) => {
            let dto = model_to_dto(model);
            (StatusCode::CREATED, Json(dto)).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "创建租户失败");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        }
    }
}

/// 查询单个租户
#[utoipa::path(
    get,
    path = "/api/tenants/{id}",
    params(("id" = i64, Path, description = "租户 ID")),
    responses(
        (status = 200, description = "查询成功", body = Tenant),
        (status = 404, description = "租户不存在"),
        (status = 500, description = "服务器内部错误"),
    ),
    tag = "tenant",
)]
pub async fn get_tenant(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Response {
    match reader::one(&state.db, tenant::Entity::find_by_id(id)).await {
        Ok(Some(model)) => Json(model_to_dto(model)).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "Tenant not found").into_response(),
        Err(e) => {
            tracing::error!(error = %e, "查询租户失败");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        }
    }
}

/// 分页查询租户列表
#[utoipa::path(
    get,
    path = "/api/tenants",
    params(("page" = Option<u64>, Query, description = "页码，默认 1"),
           ("per_page" = Option<u64>, Query, description = "每页条数，默认 20")),
    responses(
        (status = 200, description = "查询成功", body = PaginatedResult<Vec<Tenant>>),
        (status = 500, description = "服务器内部错误"),
    ),
    tag = "tenant",
)]
pub async fn list_tenants(
    State(state): State<AppState>,
    Query(query): Query<TenantListQuery>,
) -> Response {
    let pager = Pagination::new(query.page, query.per_page);

    match reader::list(&state.db, tenant::Entity::find(), &pager).await {
        Ok(result) => {
            let items: Vec<Tenant> = result.items.into_iter().map(model_to_dto).collect();
            Json(PaginatedResult {
                items,
                total: result.total,
                page: result.page,
                per_page: result.per_page,
                total_pages: result.total_pages,
            })
            .into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "查询租户列表失败");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        }
    }
}

/// 更新租户
#[utoipa::path(
    put,
    path = "/api/tenants/{id}",
    params(("id" = i64, Path, description = "租户 ID")),
    request_body = UpdateTenantRequest,
    responses(
        (status = 200, description = "更新成功", body = Tenant),
        (status = 404, description = "租户不存在"),
        (status = 500, description = "服务器内部错误"),
    ),
    tag = "tenant",
)]
pub async fn update_tenant(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<UpdateTenantRequest>,
) -> Response {
    // 先查出现有 model，不存在则 404
    let model = match reader::one(&state.db, tenant::Entity::find_by_id(id)).await {
        Ok(Some(m)) => m,
        Ok(None) => return (StatusCode::NOT_FOUND, "Tenant not found").into_response(),
        Err(e) => {
            tracing::error!(error = %e, "查询租户失败");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response();
        }
    };

    // 转为 ActiveModel，只更新请求中提供的字段
    let mut active: tenant::ActiveModel = model.into();
    if let Some(name) = req.name {
        active.name = Set(name);
    }
    if let Some(status) = req.status {
        active.status = Set(status);
    }

    match operator::update(&state.db, active).await {
        Ok(model) => Json(model_to_dto(model)).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "更新租户失败");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        }
    }
}

/// 删除租户（硬删除）
#[utoipa::path(
    delete,
    path = "/api/tenants/{id}",
    params(("id" = i64, Path, description = "租户 ID")),
    responses(
        (status = 204, description = "删除成功"),
        (status = 404, description = "租户不存在"),
        (status = 500, description = "服务器内部错误"),
    ),
    tag = "tenant",
)]
pub async fn delete_tenant(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Response {
    let model = match reader::one(&state.db, tenant::Entity::find_by_id(id)).await {
        Ok(Some(m)) => m,
        Ok(None) => return (StatusCode::NOT_FOUND, "Tenant not found").into_response(),
        Err(e) => {
            tracing::error!(error = %e, "查询租户失败");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response();
        }
    };

    let active: tenant::ActiveModel = model.into();
    match operator::delete(&state.db, active).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            tracing::error!(error = %e, "删除租户失败");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        }
    }
}

// ── 路由 ──

/// 租户资源路由（挂载到 gateway 主 Router 上）
pub fn tenant_router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/tenants",
            post(create_tenant).get(list_tenants),
        )
        .route(
            "/api/tenants/{id}",
            get(get_tenant).put(update_tenant).delete(delete_tenant),
        )
}

// ── Entity Model → schema DTO 转换 ──

fn model_to_dto(model: tenant::Model) -> Tenant {
    Tenant {
        id: model.id,
        name: model.name,
        status: model.status,
        created_at: model.created_at,
        updated_at: model.updated_at,
    }
}
