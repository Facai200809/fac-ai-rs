//! MCP 管理 handler：MCP server 的列表 / 详情 / 注册 / 删除 / 启停 / 握手检查。
//!
//! list 需合并平台级记录（`tenant_id IN (auth.tenant_id, 0)`）。
//! create / inspect 含网络连接测试（一次性 rmcp 握手，不保持连接）。
//! enable / disable / inspect / visibility 均已回归 Endpoint 框架。

// selfcheck:ignore-coverage

use std::time::Duration;

use sea_orm::{
    ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::gateway::error::ApiError;
use crate::gateway::handler::endpoint::{Endpoint, NoBody, NoQuery, Req};
use crate::gateway::handler::Namespace;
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
/// list / detail / create / delete / enable / disable / inspect / visibility 均通过 Endpoint 注册。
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
        .endpoint(Endpoint::new(
            "/{id}/enable",
            "PUT",
            "启用 MCP server",
            |s, r| Box::pin(enable_server(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/disable",
            "PUT",
            "停用 MCP server",
            |s, r| Box::pin(disable_server(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/inspect",
            "GET",
            "重新握手并返回工具清单",
            |s, r| Box::pin(inspect_server(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/visibility",
            "PATCH",
            "设置 MCP server 可见性（private | tenant，拒绝 global）",
            |s, r| Box::pin(set_mcp_visibility(s, r)),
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

    // 传输形式（缺省 auto = 运行时探测）
    let transport = parse_transport(body.transport.as_deref().unwrap_or("auto"))?;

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
    let tools = test_mcp_connection(&body.name, &body.endpoint, transport, plain_secret, timeout)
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
        transport: Set(transport.to_db_str().into()),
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

// ── 框架回归：enable / disable / inspect ──

/// 启用 MCP server（PUT /mcp/{id}/enable）
async fn enable_server(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<McpApiDTO, ApiError> {
    let path: IdPath = req.path()?;
    set_server_enabled(&state, path.id, true).await
}

/// 停用 MCP server（PUT /mcp/{id}/disable）
async fn disable_server(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<McpApiDTO, ApiError> {
    let path: IdPath = req.path()?;
    set_server_enabled(&state, path.id, false).await
}

/// 重新握手并返回工具清单（GET /mcp/{id}/inspect）
async fn inspect_server(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<McpToolListResponse, ApiError> {
    let path: IdPath = req.path()?;
    let id = path.id;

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
    let transport = crate::shared::schema::mcp::McpTransport::from_db_str(&model.transport);

    match test_mcp_connection(&server_name, &endpoint, transport, secret.as_deref(), timeout).await {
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

            Ok(McpToolListResponse {
                server_name,
                status: "connected".into(),
                tools,
                error: None,
            })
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

            Ok(McpToolListResponse {
                server_name,
                status: "failed".into(),
                tools: Vec::new(),
                error: Some(err_msg),
            })
        }
    }
}

// ── 辅助函数 ──

/// Model → DTO 转换（不含 auth_secret）
pub(crate) fn model_to_dto(m: &agent_mcp_server::Model) -> McpApiDTO {
    McpApiDTO {
        id: m.id.into(),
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
async fn set_mcp_visibility(
    state: AppState,
    req: Req<VisibilityRequest, NoQuery>,
) -> Result<McpApiDTO, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    let body = req.body();
    let id = path.id;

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
    Ok(model_to_dto(&updated))
}

/// 启用/停用 MCP server 的公共逻辑
async fn set_server_enabled(
    state: &AppState,
    id: i64,
    enabled: bool,
) -> Result<McpApiDTO, ApiError> {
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

/// 解析传输形式：auto / streamable_http / sse（非法值返回校验错误）
pub(crate) fn parse_transport(s: &str) -> Result<crate::shared::schema::mcp::McpTransport, ApiError> {
    use crate::shared::schema::mcp::McpTransport;
    match s.to_lowercase().as_str() {
        "auto" => Ok(McpTransport::Auto),
        "streamable_http" | "streamable-http" => Ok(McpTransport::StreamableHttp),
        "sse" => Ok(McpTransport::Sse),
        _ => Err(ApiError::Validation(format!(
            "不支持的传输形式: {s}（可选 auto / streamable_http / sse）"
        ))),
    }
}

/// 一次性连接测试（握手 + tools/list），复用 agent 层统一入口，connection 用后即弃
///
/// 收敛了 gateway 侧自研的 StreamableHttpClientTransport 构造，行为与 agent 运行时
/// `client::connect_and_list_tools` 完全一致（按 transport 多传输分派 + 错误分类）。
async fn test_mcp_connection(
    name: &str,
    endpoint: &str,
    transport: crate::shared::schema::mcp::McpTransport,
    auth_secret: Option<&str>,
    timeout: Duration,
) -> anyhow::Result<Vec<McpToolInfo>> {
    let (_connection, remote_tools) =
        crate::shared::mcp::client::connect_and_list_tools(
            name, endpoint, transport, auth_secret, timeout,
        )
        .await?;

    let result: Vec<McpToolInfo> = remote_tools
        .into_iter()
        .map(|t| McpToolInfo {
            name: t.name,
            description: t.description,
            input_schema: Some(t.schema),
        })
        .collect();

    tracing::info!(endpoint, tool_count = result.len(), "MCP 连接测试成功");
    Ok(result)
}
