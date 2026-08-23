//! MCP 管理 handler：MCP server 的列表 / 详情 / 注册 / 删除 / 启停 / 握手检查。
//!
//! list 需合并平台级记录（`tenant_id IN (auth.tenant_id, 0)`）。
//! create / inspect 含网络连接测试（一次性 rmcp 握手，不保持连接）。
//! enable / disable 为 PUT + 无请求体，作为独立 axum handler 在 router.rs 中注册。

// selfcheck:ignore-coverage

use std::collections::HashMap;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::response::Json;
use axum::Extension;
use sea_orm::{
    ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::gateway::error::ApiError;
use crate::gateway::handler::endpoint::{Endpoint, NoBody, NoQuery, Req};
use crate::gateway::handler::Namespace;
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::AppState;
use crate::shared::auth;
use crate::shared::db::{operator, reader};
use crate::shared::models::agent::agent_mcp_server::{self, Entity as AgentMcpServerEntity};
use crate::shared::models::base;
use crate::shared::schema::common::{PaginatedResult, Pagination};
use crate::shared::schema::agent::{Visibility, VisibilityRequest};
use crate::shared::schema::mcp::{
    CreateMcpRequest, McpApiDTO, McpToolInfo, McpToolListResponse,
};

// ── 路由组 ──

/// MCP 资源路由组。
///
/// list / detail / create / delete 通过 Endpoint 注册；
/// enable / disable / inspect 为独立 axum handler，在 router.rs 中手动挂载路由。
pub fn group() -> Namespace<AppState> {
    Namespace::new("mcp", "MCP server 管理接口", "/mcp")
        .endpoint(Endpoint::new(
            "/list",
            "GET",
            "分页查询 MCP server 列表",
            |s, r| Box::pin(list_servers(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "GET",
            "查询单条 MCP server 详情",
            |s, r| Box::pin(get_server_detail(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/create",
            "POST",
            "注册 MCP server（连接测试 + 加密落库）",
            |s, r| Box::pin(create_server(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "DELETE",
            "删除 MCP server",
            |s, r| Box::pin(delete_server(s, r)),
        ))
}

// ── 查询参数 & 路径参数 ──

/// list 端点的查询参数
#[derive(Deserialize, IntoParams)]
struct McpListQuery {
    #[serde(default)]
    page: Option<u64>,
    #[serde(default)]
    per_page: Option<u64>,
}

/// 路径参数 {id}
#[derive(Deserialize)]
struct IdPath {
    id: i64,
}

// ── Endpoint handler ──

/// 分页查询 MCP server 列表（合并 tenant_id IN (auth.tenant_id, 0)）
async fn list_servers(
    state: AppState,
    req: Req<NoBody, McpListQuery>,
) -> Result<PaginatedResult<Vec<McpApiDTO>>, ApiError> {
    let auth = req.auth()?;
    let query = req.query();

    let pagination = Pagination::new(query.page.unwrap_or(1), query.per_page.unwrap_or(20));

    let select = AgentMcpServerEntity::find()
        .filter(agent_mcp_server::Column::TenantId.is_in(vec![auth.tenant_id, 0]))
        .filter(agent_mcp_server::Column::DeletedAt.is_null())
        .order_by_desc(agent_mcp_server::Column::CreatedAt);

    let total = select.clone().count(&state.db).await?;
    let items = select
        .offset(pagination.offset())
        .limit(pagination.per_page)
        .all(&state.db)
        .await?;

    let dtos: Vec<McpApiDTO> = items.iter().map(model_to_dto).collect();
    let total_pages = if total == 0 {
        0
    } else {
        total.div_ceil(pagination.per_page)
    };

    Ok(PaginatedResult {
        items: dtos,
        total,
        page: pagination.page,
        per_page: pagination.per_page,
        total_pages,
    })
}

/// 查询单条 MCP server 详情
async fn get_server_detail(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<McpApiDTO, ApiError> {
    let path: IdPath = req.path()?;
    let model = reader::one(
        &state.db,
        AgentMcpServerEntity::find_by_id(path.id)
            .filter(agent_mcp_server::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("MCP server {} 不存在", path.id)))?;
    Ok(model_to_dto(&model))
}

/// 注册 MCP server：连接测试 → 加密密钥 → insert
async fn create_server(
    state: AppState,
    req: Req<CreateMcpRequest, NoQuery>,
) -> Result<McpApiDTO, ApiError> {
    let auth_user = req.auth()?;
    let body = req.body();

    let auth_type = body.auth_type.as_deref().unwrap_or("none");
    let description = body.description.clone().unwrap_or_default();

    // 校验认证方式
    if !matches!(auth_type, "none" | "bearer" | "api_key") {
        return Err(ApiError::Validation(format!(
            "不支持的认证方式: {auth_type}（可选 none / bearer / api_key）"
        )));
    }

    // 认证密钥校验
    let needs_secret = matches!(auth_type, "bearer" | "api_key");
    let plain_secret = body.auth_secret.as_deref();
    if needs_secret && plain_secret.map(|s| s.is_empty()).unwrap_or(true) {
        return Err(ApiError::Validation(format!(
            "认证方式 {auth_type} 需要提供 auth_secret"
        )));
    }
    if !needs_secret && plain_secret.is_some() {
        return Err(ApiError::Validation(
            "认证方式 none 不需要 auth_secret".into(),
        ));
    }

    // 连接测试（握手 + tools/list，拉到工具清单供落库）
    let timeout = Duration::from_secs(state.tool_timeout_secs);
    let tools = test_mcp_connection(&body.endpoint, plain_secret, timeout)
        .await
        .map_err(|e| ApiError::Validation(format!("连接测试失败: {e}")))?;

    // 加密密钥
    let encrypted_secret = if let Some(plain) = plain_secret {
        let key = state
            .mcp_secret_key
            .as_ref()
            .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("未配置 mcp-secret-key，无法加密密钥")))?;
        Some(auth::encrypt_secret(plain, key)?)
    } else {
        None
    };

    // 同名检查
    let existing = AgentMcpServerEntity::find()
        .filter(agent_mcp_server::Column::TenantId.eq(auth_user.tenant_id))
        .filter(agent_mcp_server::Column::Name.eq(&body.name))
        .filter(agent_mcp_server::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?;
    if existing.is_some() {
        return Err(ApiError::Validation(format!(
            "MCP server '{}' 已存在（同租户下 name 唯一）",
            body.name
        )));
    }

    // 插入 DB
    let now = base::now_millis();
    let active = agent_mcp_server::ActiveModel {
        id: Set(base::next_id()),
        tenant_id: Set(auth_user.tenant_id),
        owner_user_id: Set(auth_user.user_id),
        name: Set(body.name.clone()),
        description: Set(description),
        endpoint: Set(body.endpoint.clone()),
        transport: Set("streamable_http".into()),
        auth_type: Set(auth_type.into()),
        auth_secret: Set(encrypted_secret),
        enabled: Set(true),
        status: Set("connected".into()),
        visibility: Set("private".into()),
        last_error: Set(None),
        last_synced_at: Set(Some(now)),
        tools: Set(Some(serde_json::to_value(&tools)?)),
        created_at: Set(now),
        updated_at: Set(now),
        deleted_at: Set(None),
    };
    let model = operator::insert(&state.db, active).await?;
    tracing::info!(
        server = %body.name,
        tenant = auth_user.tenant_id,
        "MCP server 注册成功"
    );
    Ok(model_to_dto(&model))
}

/// 删除 MCP server（软删）
async fn delete_server(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<McpApiDTO, ApiError> {
    let path: IdPath = req.path()?;
    let model = reader::one(
        &state.db,
        AgentMcpServerEntity::find_by_id(path.id)
            .filter(agent_mcp_server::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("MCP server {} 不存在", path.id)))?;

    let dto = model_to_dto(&model);
    let active: agent_mcp_server::ActiveModel = model.into();
    operator::soft_delete(&state.db, active).await?;
    Ok(dto)
}

// ── 独立 axum handler（enable / disable / inspect）──

/// 启用 MCP server（PUT /mcp/{id}/enable）
pub async fn enable_server(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
) -> Result<Json<McpApiDTO>, ApiError> {
    set_server_enabled(&state, &params, true).await.map(Json)
}

/// 停用 MCP server（PUT /mcp/{id}/disable）
pub async fn disable_server(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
) -> Result<Json<McpApiDTO>, ApiError> {
    set_server_enabled(&state, &params, false).await.map(Json)
}

/// 重新握手并返回工具清单（GET /mcp/{id}/inspect）
pub async fn inspect_server(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthUser>,
    Path(params): Path<HashMap<String, String>>,
) -> Result<Json<McpToolListResponse>, ApiError> {
    let id: i64 = params
        .get("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 id 参数".into()))?;

    let model = reader::one(
        &state.db,
        AgentMcpServerEntity::find_by_id(id)
            .filter(agent_mcp_server::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("MCP server {} 不存在", id)))?;

    let server_name = model.name.clone();
    let endpoint = model.endpoint.clone();

    // 解密密钥
    let secret = if model.auth_type != "none" {
        let key = state.mcp_secret_key.as_ref().ok_or_else(|| {
            ApiError::Internal(anyhow::anyhow!("未配置 mcp-secret-key，无法解密密钥"))
        })?;
        match &model.auth_secret {
            Some(cipher) => Some(auth::decrypt_secret(cipher, key)?),
            None => None,
        }
    } else {
        None
    };

    let timeout = Duration::from_secs(state.tool_timeout_secs);

    match test_mcp_connection(&endpoint, secret.as_deref(), timeout).await {
        Ok(tools) => {
            // 回写成功状态 + 工具清单缓存
            let now = base::now_millis();
            let mut active: agent_mcp_server::ActiveModel = model.into();
            active.status = Set("connected".into());
            active.last_error = Set(None);
            active.last_synced_at = Set(Some(now));
            active.tools = Set(Some(serde_json::to_value(&tools)?));
            active.updated_at = Set(now);
            operator::update(&state.db, active).await.ok();

            Ok(Json(McpToolListResponse {
                server_name,
                status: "connected".into(),
                tools,
                error: None,
            }))
        }
        Err(e) => {
            // 回写失败状态
            let now = base::now_millis();
            let err_msg = e.to_string();
            let mut active: agent_mcp_server::ActiveModel = model.into();
            active.status = Set("failed".into());
            active.last_error = Set(Some(err_msg.clone()));
            active.updated_at = Set(now);
            operator::update(&state.db, active).await.ok();

            Ok(Json(McpToolListResponse {
                server_name,
                status: "failed".into(),
                tools: Vec::new(),
                error: Some(err_msg),
            }))
        }
    }
}

// ── 辅助函数 ──

/// Model → DTO 转换（不含 auth_secret）
pub(crate) fn model_to_dto(m: &agent_mcp_server::Model) -> McpApiDTO {
    McpApiDTO {
        id: m.id,
        name: m.name.clone(),
        description: m.description.clone(),
        endpoint: m.endpoint.clone(),
        transport: m.transport.clone(),
        auth_type: m.auth_type.clone(),
        enabled: m.enabled,
        status: m.status.clone(),
        last_error: m.last_error.clone(),
        last_synced_at: m.last_synced_at,
        tools: m
            .tools
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        created_at: m.created_at,
        updated_at: m.updated_at,
    }
}

/// 设置 MCP server 可见性（PATCH /mcp/{id}/visibility）
///
/// 可见性管理（ADR-031 §12.2）：mcp 不上市场，仅允许 private | tenant，
/// 非本人（非平台）/ 非本租户不可改；请求 `global` 被拒绝（422）。
pub async fn set_mcp_visibility(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    Extension(auth): Extension<AuthUser>,
    Json(body): Json<VisibilityRequest>,
) -> Result<Json<McpApiDTO>, ApiError> {
    let id: i64 = params
        .get("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 id 参数".into()))?;

    let visibility = Visibility::from_db_str(&body.visible)
        .ok_or_else(|| ApiError::Validation(format!("无效的可见性: {}", body.visible)))?;
    // mcp 不上市场：不允许 global（强拒 → 422）
    if matches!(visibility, Visibility::Global) {
        return Err(ApiError::Validation(format!(
            "MCP server 不支持 global 可见性（mcp 不上市场），仅 private | tenant"
        )));
    }

    let model = reader::one(
        &state.db,
        AgentMcpServerEntity::find_by_id(id)
            .filter(agent_mcp_server::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("MCP server {} 不存在", id)))?;

    // 租户 + owner 隔离：非本租户 / 非本人（非平台）不可改可见性
    if model.tenant_id != auth.tenant_id && model.tenant_id != 0 {
        return Err(ApiError::Forbidden(format!(
            "MCP server {} 不属于当前租户",
            id
        )));
    }
    if model.owner_user_id != 0 && model.owner_user_id != auth.user_id {
        return Err(ApiError::Forbidden(format!(
            "MCP server {} 非本人所有，无权修改可见性",
            id
        )));
    }

    let mut active: agent_mcp_server::ActiveModel = model.into();
    active.visibility = Set(visibility.to_db_str().to_string());
    let updated = operator::update(&state.db, active).await?;
    Ok(Json(model_to_dto(&updated)))
}

/// 启用/停用 MCP server 的公共逻辑
async fn set_server_enabled(
    state: &AppState,
    params: &HashMap<String, String>,
    enabled: bool,
) -> Result<McpApiDTO, ApiError> {
    let id: i64 = params
        .get("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 id 参数".into()))?;

    let model = reader::one(
        &state.db,
        AgentMcpServerEntity::find_by_id(id)
            .filter(agent_mcp_server::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("MCP server {} 不存在", id)))?;

    let mut active: agent_mcp_server::ActiveModel = model.into();
    active.enabled = Set(enabled);
    let updated = operator::update(&state.db, active).await?;
    Ok(model_to_dto(&updated))
}

// ── MCP 连接测试（一次性握手，不保持连接）──

/// 一次性连接测试（握手 + tools/list），不保持连接
///
/// gateway 不调 agent 层 `connect_and_list_tools`（返回 McpConnection 持有 rmcp service，
/// 属运行时适配器）。此处直接用 rmcp StreamableHttpClientTransport 做测试性握手。
async fn test_mcp_connection(
    endpoint: &str,
    auth_secret: Option<&str>,
    timeout: Duration,
) -> anyhow::Result<Vec<McpToolInfo>> {
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::ServiceExt;

    // 构造 transport config
    let mut config = StreamableHttpClientTransportConfig::with_uri(endpoint);
    if let Some(token) = auth_secret {
        config = config.auth_header(token);
    }
    let transport = StreamableHttpClientTransport::from_config(config);

    // 握手（initialize + initialized）
    let service = tokio::time::timeout(timeout, ().serve(transport))
        .await
        .map_err(|_| {
            anyhow::anyhow!("MCP server 握手超时（endpoint={endpoint}）")
        })?
        .map_err(|e| {
            anyhow::anyhow!("MCP server 握手失败（endpoint={endpoint}）：{e}")
        })?;

    // 拉取工具清单
    let tools = tokio::time::timeout(timeout, service.peer().list_all_tools())
        .await
        .map_err(|_| {
            anyhow::anyhow!("MCP server 工具拉取超时（endpoint={endpoint}）")
        })?
        .map_err(|e| {
            anyhow::anyhow!("MCP server 工具拉取失败（endpoint={endpoint}）：{e}")
        })?;

    let result: Vec<McpToolInfo> = tools
        .into_iter()
        .map(|t| McpToolInfo {
            name: t.name.to_string(),
            description: t
                .description
                .as_ref()
                .map(|d| d.to_string())
                .unwrap_or_default(),
            input_schema: Some(t.schema_as_json_value()),
        })
        .collect();

    tracing::info!(endpoint, tool_count = result.len(), "MCP 连接测试成功");
    Ok(result)
}
