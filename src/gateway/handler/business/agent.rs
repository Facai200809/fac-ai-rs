//! Agent 定义管理 handler：agent 定义 CRUD + skill/mcp 绑定 + 装配只读视图。
//!
//! 数据访问沿 skill.rs / mcp.rs 先例（`shared/db` 泛型 + `shared/models`），**不 import 应用层**。
//! owner/租户隔离在 handler 内显式校验（对齐 mcp.rs 先例）：
//! - 所有 agent 操作 `tenant_id = auth.tenant_id`，owner 维度 `owner_user_id = auth.user_id || 0(平台)`
//! - 绑定入口 = 可见性判定（ADR-031 §12.2）：skill 允许"自有 Private / Tenant / Global"（跨租户市场可绑）；
//!   mcp 强拒 Global（422）并限定 `tenant_id == auth.tenant_id`（仅本租户可绑，mcp 不上市场硬约束落地处）。
//!
//! get_def 是纯只读装配视图（复用 AgentDef DTO），不触碰 LoopEngine 运行时。

// selfcheck:ignore-coverage

use std::collections::HashMap;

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
use crate::shared::db::{operator, reader};
use crate::shared::models::agent::agent_def::{self, Entity as AgentDefEntity};
use crate::shared::models::agent::agent_mcp_binding::{self, Entity as AgentMcpBindingEntity};
use crate::shared::models::agent::agent_mcp_server::{self, Entity as AgentMcpServerEntity};
use crate::shared::models::agent::agent_skill::{self, Entity as AgentSkillEntity};
use crate::shared::models::agent::agent_skill_binding::{self, Entity as AgentSkillBindingEntity};
use crate::shared::schema::agent::{
    AgentDef, AgentDetail, AgentListItem, AgentMcpBrief, AgentMeta, AgentSkillBrief,
    CreateAgentRequest, UpdateAgentRequest, Visibility,
};
use crate::shared::schema::common::{PaginatedResult, Pagination};
use crate::shared::schema::mcp::{McpApiDTO, McpAuthType, McpServerMeta, McpServerStatus};
use crate::shared::schema::skill::{SkillApiDTO, SkillMeta, SkillSource, SkillTrustLevel};

// 复用 skill.rs / mcp.rs 的 Model→DTO 转换（同一段代码不复制粘贴，coding-rule §8）
use super::mcp::model_to_dto as model_to_mcp_dto;
use super::skill::model_to_dto as model_to_skill_dto;

// ── 路由组 ──

/// Agent 定义资源路由组。
///
/// list / detail / create / update / delete / bind / unbind 通过 Endpoint 注册；
/// get_def（装配只读视图，需聚合绑定技能/mcp）为独立 axum handler，在 router.rs 中手动挂载。
pub fn group() -> Namespace<AppState> {
    Namespace::new("agent", "Agent 定义管理接口", "/agent")
        .endpoint(Endpoint::new(
            "/list",
            "GET",
            "分页查询 agent 定义列表",
            |s, r| Box::pin(list_agents(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "GET",
            "查询单个 agent 定义详情",
            |s, r| Box::pin(get_agent(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/create",
            "POST",
            "创建 agent 定义",
            |s, r| Box::pin(create_agent(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "PUT",
            "更新 agent 定义",
            |s, r| Box::pin(update_agent(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "DELETE",
            "删除 agent 定义（软删）",
            |s, r| Box::pin(delete_agent(s, r)),
        ))
}

// bind / unbind（PUT/DELETE + 无请求体）不再经 Endpoint 框架：
// `NoBody + NoQuery` 的 register 仅支持 GET/DELETE，PUT 会 panic（endpoint.rs 红线）。
// 与 mcp enable/disable 先例一致，改为独立 axum handler，在 router.rs 中手动挂载。

// ── 查询 / 路径参数 ──

/// list 端点的查询参数
#[derive(Deserialize, IntoParams)]
struct AgentListQuery {
    #[serde(default)]
    page: Option<u64>,
    #[serde(default)]
    per_page: Option<u64>,
}

/// 路径参数 {id}（detail / update / delete）
#[derive(Deserialize)]
struct IdPath {
    id: i64,
}

// ── Endpoint handler：CRUD ──

/// 分页查询 agent 定义列表（合并平台级 tenant_id=0），item 携带绑定 skill/mcp 轻量摘要。
async fn list_agents(
    state: AppState,
    req: Req<NoBody, AgentListQuery>,
) -> Result<PaginatedResult<Vec<AgentListItem>>, ApiError> {
    let auth = req.auth()?;
    let query = req.query();

    let pagination = Pagination::new(query.page.unwrap_or(1), query.per_page.unwrap_or(20));

    let select = AgentDefEntity::find()
        .filter(agent_def::Column::TenantId.is_in(vec![auth.tenant_id, 0]))
        .filter(agent_def::Column::DeletedAt.is_null())
        .order_by_desc(agent_def::Column::CreatedAt);

    let total = select.clone().count(&state.db).await?;
    let items = select
        .offset(pagination.offset())
        .limit(pagination.per_page)
        .all(&state.db)
        .await?;

    // 批量聚合所有分页项 agent 的绑定集（一次取关联行，避免 N+1）
    let agent_ids: Vec<i64> = items.iter().map(|m| m.id).collect();
    let (skills_by_agent, mcps_by_agent) = load_bound_briefs(&state, &agent_ids).await?;

    let resp_items: Vec<AgentListItem> = items
        .iter()
        .map(|m| {
            let meta = model_to_meta(m);
            let skills = skills_by_agent.get(&m.id).cloned().unwrap_or_default();
            let mcps = mcps_by_agent.get(&m.id).cloned().unwrap_or_default();
            AgentListItem { meta, skills, mcps }
        })
        .collect();

    let total_pages = if total == 0 {
        0
    } else {
        total.div_ceil(pagination.per_page)
    };

    Ok(PaginatedResult {
        items: resp_items,
        total,
        page: pagination.page,
        per_page: pagination.per_page,
        total_pages,
    })
}

/// 查询单个 agent 定义详情（owner/租户隔离），携带完整绑定集（含 tools）。
async fn get_agent(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<AgentDetail, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    let model = ensure_agent_belongs(&state, auth, path.id).await?;

    let (skills, mcps) = load_bound_full(&state, path.id).await?;
    Ok(AgentDetail {
        meta: model_to_meta(&model),
        skills,
        mcps,
    })
}

/// 创建 agent 定义（owner = 当前用户）
async fn create_agent(
    state: AppState,
    req: Req<CreateAgentRequest, NoQuery>,
) -> Result<AgentMeta, ApiError> {
    let auth = req.auth()?;
    let body = req.body();

    // 同名检查（同租户 + 同 owner）
    let existing = AgentDefEntity::find()
        .filter(agent_def::Column::TenantId.eq(auth.tenant_id))
        .filter(agent_def::Column::OwnerUserId.eq(auth.user_id))
        .filter(agent_def::Column::Name.eq(&body.name))
        .filter(agent_def::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?;
    if existing.is_some() {
        return Err(ApiError::Validation(format!(
            "Agent '{}' 已存在（同租户 + 同 owner 下 name 唯一）",
            body.name
        )));
    }

    let active = agent_def::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        owner_user_id: Set(auth.user_id),
        name: Set(body.name.clone()),
        description: Set(body.description.clone()),
        system_prompt: Set(body.system_prompt.clone()),
        model: Set(body.model.clone()),
        max_turns: Set(body.max_turns),
        max_cost_usd: Set(body.max_cost_usd),
        enabled: Set(true),
        ..Default::default()
    };
    let model = operator::insert(&state.db, active).await?;
    tracing::info!(agent = %body.name, owner = auth.user_id, "Agent 定义创建成功");
    Ok(model_to_meta(&model))
}

/// 更新 agent 定义（仅更新传入的非空字段）
async fn update_agent(
    state: AppState,
    req: Req<UpdateAgentRequest, NoQuery>,
) -> Result<AgentMeta, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    let body = req.body();

    let model = ensure_agent_belongs(&state, auth, path.id).await?;
    let mut active: agent_def::ActiveModel = model.into();

    if let Some(v) = &body.name {
        active.name = Set(v.clone());
    }
    if let Some(v) = &body.description {
        active.description = Set(v.clone());
    }
    if let Some(v) = &body.system_prompt {
        active.system_prompt = Set(v.clone());
    }
    if let Some(v) = &body.model {
        active.model = Set(v.clone());
    }
    if let Some(v) = body.max_turns {
        active.max_turns = Set(v);
    }
    if let Some(v) = body.max_cost_usd {
        active.max_cost_usd = Set(v);
    }
    if let Some(v) = body.enabled {
        active.enabled = Set(v);
    }

    let updated = operator::update(&state.db, active).await?;
    Ok(model_to_meta(&updated))
}

/// 删除 agent 定义（软删）+ 级联软删绑定关系
async fn delete_agent(state: AppState, req: Req<NoBody, NoQuery>) -> Result<AgentMeta, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;

    let model = ensure_agent_belongs(&state, auth, path.id).await?;
    let meta = model_to_meta(&model);

    // 级联软删绑定（保留审计，唯一索引按 deleted_at 过滤，允许后续重建）
    let skill_bindings = AgentSkillBindingEntity::find()
        .filter(agent_skill_binding::Column::AgentId.eq(path.id))
        .filter(agent_skill_binding::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    for b in skill_bindings {
        let active: agent_skill_binding::ActiveModel = b.into();
        operator::soft_delete(&state.db, active).await?;
    }
    let mcp_bindings = AgentMcpBindingEntity::find()
        .filter(agent_mcp_binding::Column::AgentId.eq(path.id))
        .filter(agent_mcp_binding::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    for b in mcp_bindings {
        let active: agent_mcp_binding::ActiveModel = b.into();
        operator::soft_delete(&state.db, active).await?;
    }

    let active: agent_def::ActiveModel = model.into();
    operator::soft_delete(&state.db, active).await?;
    Ok(meta)
}

// ── 独立 axum handler：绑定管理（PUT / DELETE + 无请求体）──

/// 绑定 skill 到 agent（可见性门槛：Private 仅本人/平台可绑；Tenant/Global 可绑）
/// PUT /agent/{id}/skill/{skill_id}
pub async fn bind_skill(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    Extension(auth): Extension<AuthUser>,
) -> Result<Json<AgentMeta>, ApiError> {
    let skill_id: i64 = params
        .get("skill_id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 skill_id 参数".into()))?;
    let id: i64 = params
        .get("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 id 参数".into()))?;

    ensure_agent_belongs(&state, &auth, id).await?;

    // 校验 skill 有"入口"（ADR-031 §12.2）：可见性非 Private，或 Private 但 owner 为本人/平台
    let skill = reader::one(
        &state.db,
        AgentSkillEntity::find_by_id(skill_id)
            .filter(agent_skill::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("技能 {} 不存在", skill_id)))?;

    let vis = Visibility::from_db_str(&skill.visibility).unwrap_or_default();
    let is_own = skill.owner_user_id == auth.user_id || skill.owner_user_id == 0;
    if vis == Visibility::Private && !is_own {
        return Err(ApiError::Forbidden(format!(
            "技能 {} 为 Private 且非本人/平台所有，无权绑定",
            skill.name
        )));
    }

    insert_skill_binding(&state, &auth, id, skill_id).await?;
    let model = ensure_agent_belongs(&state, &auth, id).await?;
    Ok(Json(model_to_meta(&model)))
}

/// 从 agent 解绑 skill（软删绑定行）
/// DELETE /agent/{id}/skill/{skill_id}
pub async fn unbind_skill(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    Extension(auth): Extension<AuthUser>,
) -> Result<Json<AgentMeta>, ApiError> {
    let skill_id: i64 = params
        .get("skill_id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 skill_id 参数".into()))?;
    let id: i64 = params
        .get("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 id 参数".into()))?;

    ensure_agent_belongs(&state, &auth, id).await?;
    soft_delete_skill_binding(&state, id, skill_id).await?;

    let model = ensure_agent_belongs(&state, &auth, id).await?;
    Ok(Json(model_to_meta(&model)))
}

/// 绑定 mcp server 到 agent（仅本租户可绑；mcp 强拒 global → 422）
/// PUT /agent/{id}/mcp/{server_id}
pub async fn bind_mcp(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    Extension(auth): Extension<AuthUser>,
) -> Result<Json<AgentMeta>, ApiError> {
    let server_id: i64 = params
        .get("server_id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 server_id 参数".into()))?;
    let id: i64 = params
        .get("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 id 参数".into()))?;

    ensure_agent_belongs(&state, &auth, id).await?;

    let server = reader::one(
        &state.db,
        AgentMcpServerEntity::find_by_id(server_id)
            .filter(agent_mcp_server::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("MCP server {} 不存在", server_id)))?;

    // mcp 不上市场（ADR-031）：强拒 global
    let vis = Visibility::from_db_str(&server.visibility).unwrap_or_default();
    if vis == Visibility::Global {
        return Err(ApiError::Validation(format!(
            "MCP server '{}' 不允许为全局可见（mcp 不上市场）",
            server.name
        )));
    }
    // 仅本租户空间可绑定
    if server.tenant_id != auth.tenant_id {
        return Err(ApiError::Forbidden(format!(
            "MCP server '{}' 不属于当前租户，无权绑定",
            server.name
        )));
    }

    insert_mcp_binding(&state, &auth, id, server_id).await?;
    let model = ensure_agent_belongs(&state, &auth, id).await?;
    Ok(Json(model_to_meta(&model)))
}

/// 从 agent 解绑 mcp server（软删绑定行）
/// DELETE /agent/{id}/mcp/{server_id}
pub async fn unbind_mcp(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    Extension(auth): Extension<AuthUser>,
) -> Result<Json<AgentMeta>, ApiError> {
    let server_id: i64 = params
        .get("server_id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 server_id 参数".into()))?;
    let id: i64 = params
        .get("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 id 参数".into()))?;

    ensure_agent_belongs(&state, &auth, id).await?;
    soft_delete_mcp_binding(&state, id, server_id).await?;

    let model = ensure_agent_belongs(&state, &auth, id).await?;
    Ok(Json(model_to_meta(&model)))
}

// ── 辅助：agent 绑定集聚合（list 轻量摘要批量版 / detail 完整版 / def 元数据版）──

/// 批量加载多个 agent 的绑定 skill/mcp 轻量摘要，返回 `{agent_id: Vec<brief>}` 映射。
///
/// 一次查询全部关联行后再按 agent 分组，避免列表分页下的 N+1 查询。
/// 绑定集不限定租户（跨租户市场订阅的 skill 原本可属其他 owner/tenant）。
async fn load_bound_briefs(
    state: &AppState,
    agent_ids: &[i64],
) -> Result<(HashMap<i64, Vec<AgentSkillBrief>>, HashMap<i64, Vec<AgentMcpBrief>>), ApiError> {
    let mut skills_by_agent: HashMap<i64, Vec<AgentSkillBrief>> = HashMap::new();
    let mut mcps_by_agent: HashMap<i64, Vec<AgentMcpBrief>> = HashMap::new();
    if agent_ids.is_empty() {
        return Ok((skills_by_agent, mcps_by_agent));
    }

    // skill 绑定行 → 去重 resource ids → 取行 → 按 agent 归组
    let skill_bindings = AgentSkillBindingEntity::find()
        .filter(agent_skill_binding::Column::AgentId.is_in(agent_ids.to_vec()))
        .filter(agent_skill_binding::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    let skill_ids: Vec<i64> = skill_bindings.iter().map(|b| b.skill_id).collect();
    let skill_rows = if skill_ids.is_empty() {
        Vec::new()
    } else {
        AgentSkillEntity::find()
            .filter(agent_skill::Column::Id.is_in(skill_ids))
            .filter(agent_skill::Column::DeletedAt.is_null())
            .all(&state.db)
            .await?
    };
    let skill_by_id: HashMap<i64, &agent_skill::Model> =
        skill_rows.iter().map(|r| (r.id, r)).collect();
    for b in &skill_bindings {
        if let Some(row) = skill_by_id.get(&b.skill_id) {
            skills_by_agent
                .entry(b.agent_id)
                .or_default()
                .push(model_to_skill_brief(row));
        }
    }

    // mcp 绑定行 → 去重 resource ids → 取行 → 按 agent 归组
    let mcp_bindings = AgentMcpBindingEntity::find()
        .filter(agent_mcp_binding::Column::AgentId.is_in(agent_ids.to_vec()))
        .filter(agent_mcp_binding::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    let mcp_ids: Vec<i64> = mcp_bindings.iter().map(|b| b.mcp_server_id).collect();
    let mcp_rows = if mcp_ids.is_empty() {
        Vec::new()
    } else {
        AgentMcpServerEntity::find()
            .filter(agent_mcp_server::Column::Id.is_in(mcp_ids))
            .filter(agent_mcp_server::Column::DeletedAt.is_null())
            .all(&state.db)
            .await?
    };
    let mcp_by_id: HashMap<i64, &agent_mcp_server::Model> =
        mcp_rows.iter().map(|r| (r.id, r)).collect();
    for b in &mcp_bindings {
        if let Some(row) = mcp_by_id.get(&b.mcp_server_id) {
            mcps_by_agent
                .entry(b.agent_id)
                .or_default()
                .push(model_to_mcp_brief(row));
        }
    }

    Ok((skills_by_agent, mcps_by_agent))
}

/// 加载单个 agent 绑定的 skill 完整 DTO 列表（`SkillApiDTO`）。
async fn load_bound_skill_dtos(state: &AppState, agent_id: i64) -> Result<Vec<SkillApiDTO>, ApiError> {
    let bindings = AgentSkillBindingEntity::find()
        .filter(agent_skill_binding::Column::AgentId.eq(agent_id))
        .filter(agent_skill_binding::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    let ids: Vec<i64> = bindings.iter().map(|b| b.skill_id).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = AgentSkillEntity::find()
        .filter(agent_skill::Column::Id.is_in(ids))
        .filter(agent_skill::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    Ok(rows.iter().map(model_to_skill_dto).collect())
}

/// 加载单个 agent 绑定的 MCP server 完整 DTO 列表（`McpApiDTO`）。
async fn load_bound_mcp_dtos(state: &AppState, agent_id: i64) -> Result<Vec<McpApiDTO>, ApiError> {
    let bindings = AgentMcpBindingEntity::find()
        .filter(agent_mcp_binding::Column::AgentId.eq(agent_id))
        .filter(agent_mcp_binding::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    let ids: Vec<i64> = bindings.iter().map(|b| b.mcp_server_id).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = AgentMcpServerEntity::find()
        .filter(agent_mcp_server::Column::Id.is_in(ids))
        .filter(agent_mcp_server::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    Ok(rows.iter().map(model_to_mcp_dto).collect())
}

/// 加载单个 agent 的完整绑定集（`SkillApiDTO` / `McpApiDTO`，含 tools 缓存）。
async fn load_bound_full(
    state: &AppState,
    agent_id: i64,
) -> Result<(Vec<SkillApiDTO>, Vec<McpApiDTO>), ApiError> {
    let skills = load_bound_skill_dtos(state, agent_id).await?;
    let mcps = load_bound_mcp_dtos(state, agent_id).await?;
    Ok((skills, mcps))
}

// ── 独立 axum handler：get_def（装配只读视图）──

/// GET /agent/{id}/def —— 装配只读视图（复用 AgentDef DTO，不触碰运行时）。
///
/// 返回 agent 定义 + 绑定集（skill / mcp 元数据），供前端只读查看当前能力面。
pub async fn get_agent_def(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    Extension(auth): Extension<AuthUser>,
) -> Result<Json<AgentDef>, ApiError> {
    let id: i64 = params
        .get("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 id 参数".into()))?;

    let agent = ensure_agent_belongs(&state, &auth, id).await?;
    let meta = model_to_meta(&agent);

    // skill 绑定集
    let skill_bindings = AgentSkillBindingEntity::find()
        .filter(agent_skill_binding::Column::AgentId.eq(id))
        .filter(agent_skill_binding::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    let skill_ids: Vec<i64> = skill_bindings.iter().map(|b| b.skill_id).collect();
    let mut skills = Vec::new();
    if !skill_ids.is_empty() {
        let skill_rows = AgentSkillEntity::find()
            .filter(agent_skill::Column::Id.is_in(skill_ids))
            .filter(agent_skill::Column::DeletedAt.is_null())
            .all(&state.db)
            .await?;
        skills = skill_rows.iter().map(model_to_skill_meta).collect();
    }

    // mcp 绑定集
    let mcp_bindings = AgentMcpBindingEntity::find()
        .filter(agent_mcp_binding::Column::AgentId.eq(id))
        .filter(agent_mcp_binding::Column::DeletedAt.is_null())
        .all(&state.db)
        .await?;
    let mcp_ids: Vec<i64> = mcp_bindings.iter().map(|b| b.mcp_server_id).collect();
    let mut mcps = Vec::new();
    if !mcp_ids.is_empty() {
        let mcp_rows = AgentMcpServerEntity::find()
            .filter(agent_mcp_server::Column::Id.is_in(mcp_ids))
            .filter(agent_mcp_server::Column::DeletedAt.is_null())
            .all(&state.db)
            .await?;
        mcps = mcp_rows.iter().map(model_to_mcp_meta).collect();
    }

    Ok(Json(AgentDef { meta, skills, mcps }))
}

/// GET /agent/{id}/skills —— 查询 agent 绑定的 skill 列表（含 id，供前端展示/解绑）。
///
/// 返回 `SkillApiDTO`（含 snowflake→string 序列化的 `id`），绑定集不限定租户——
/// 跨租户市场订阅的 skill 原本可能属于其他 owner/tenant（ADR-031 §12.2）。
pub async fn list_agent_skills(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    Extension(auth): Extension<AuthUser>,
) -> Result<Json<Vec<SkillApiDTO>>, ApiError> {
    let id: i64 = params
        .get("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 id 参数".into()))?;

    ensure_agent_belongs(&state, &auth, id).await?;

    let skills = load_bound_skill_dtos(&state, id).await?;
    Ok(Json(skills))
}

/// GET /agent/{id}/mcps —— 查询 agent 绑定的 MCP server 列表（含 id，供前端展示/解绑）。
///
/// 返回 `McpApiDTO`（含 snowflake→string 序列化的 `id`）。绑定仅限本租户语义已在
/// bind 校验保证，此处按 mcp_server_id 取行（对齐 get_agent_def）。
pub async fn list_agent_mcps(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    Extension(auth): Extension<AuthUser>,
) -> Result<Json<Vec<McpApiDTO>>, ApiError> {
    let id: i64 = params
        .get("id")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| ApiError::Validation("无效的 id 参数".into()))?;

    ensure_agent_belongs(&state, &auth, id).await?;

    let mcps = load_bound_mcp_dtos(&state, id).await?;
    Ok(Json(mcps))
}

// ── 辅助函数 ──

/// 加载 agent 定义并校验归属（tenant + owner/平台）。
async fn ensure_agent_belongs(
    state: &AppState,
    auth: &AuthUser,
    id: i64,
) -> Result<agent_def::Model, ApiError> {
    let model = reader::one(
        &state.db,
        AgentDefEntity::find_by_id(id).filter(agent_def::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("Agent 定义 {} 不存在", id)))?;

    // 租户隔离
    if model.tenant_id != auth.tenant_id && model.tenant_id != 0 {
        return Err(ApiError::Forbidden(format!(
            "Agent 定义 {} 不属于当前租户",
            id
        )));
    }
    // owner 隔离：平台级（owner_user_id=0）或本人
    if model.owner_user_id != 0 && model.owner_user_id != auth.user_id {
        return Err(ApiError::Forbidden(format!(
            "Agent 定义 {} 非本人所有，无权操作",
            id
        )));
    }
    Ok(model)
}

/// 插入 skill 绑定（重复绑定→409 语义用 Validation 表达）
async fn insert_skill_binding(
    state: &AppState,
    auth: &AuthUser,
    agent_id: i64,
    skill_id: i64,
) -> Result<(), ApiError> {
    let existing = AgentSkillBindingEntity::find()
        .filter(agent_skill_binding::Column::AgentId.eq(agent_id))
        .filter(agent_skill_binding::Column::SkillId.eq(skill_id))
        .filter(agent_skill_binding::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?;
    if existing.is_some() {
        return Err(ApiError::Validation(format!(
            "skill {skill_id} 已绑定到 agent {agent_id}"
        )));
    }
    let active = agent_skill_binding::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        agent_id: Set(agent_id),
        skill_id: Set(skill_id),
        ..Default::default()
    };
    operator::insert(&state.db, active).await?;
    Ok(())
}

/// 软删 skill 绑定行（不存在则不报错，幂等）
async fn soft_delete_skill_binding(
    state: &AppState,
    agent_id: i64,
    skill_id: i64,
) -> Result<(), ApiError> {
    if let Some(b) = AgentSkillBindingEntity::find()
        .filter(agent_skill_binding::Column::AgentId.eq(agent_id))
        .filter(agent_skill_binding::Column::SkillId.eq(skill_id))
        .filter(agent_skill_binding::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
    {
        let active: agent_skill_binding::ActiveModel = b.into();
        operator::soft_delete(&state.db, active).await?;
    }
    Ok(())
}

/// 插入 mcp 绑定（重复绑定→Validation）
async fn insert_mcp_binding(
    state: &AppState,
    auth: &AuthUser,
    agent_id: i64,
    server_id: i64,
) -> Result<(), ApiError> {
    let existing = AgentMcpBindingEntity::find()
        .filter(agent_mcp_binding::Column::AgentId.eq(agent_id))
        .filter(agent_mcp_binding::Column::McpServerId.eq(server_id))
        .filter(agent_mcp_binding::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?;
    if existing.is_some() {
        return Err(ApiError::Validation(format!(
            "mcp server {server_id} 已绑定到 agent {agent_id}"
        )));
    }
    let active = agent_mcp_binding::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        agent_id: Set(agent_id),
        mcp_server_id: Set(server_id),
        ..Default::default()
    };
    operator::insert(&state.db, active).await?;
    Ok(())
}

/// 软删 mcp 绑定行（不存在则不报错，幂等）
async fn soft_delete_mcp_binding(
    state: &AppState,
    agent_id: i64,
    server_id: i64,
) -> Result<(), ApiError> {
    if let Some(b) = AgentMcpBindingEntity::find()
        .filter(agent_mcp_binding::Column::AgentId.eq(agent_id))
        .filter(agent_mcp_binding::Column::McpServerId.eq(server_id))
        .filter(agent_mcp_binding::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
    {
        let active: agent_mcp_binding::ActiveModel = b.into();
        operator::soft_delete(&state.db, active).await?;
    }
    Ok(())
}

// ── Model → DTO ──

/// agent_def Model → AgentMeta
fn model_to_meta(m: &agent_def::Model) -> AgentMeta {
    AgentMeta {
        id: m.id,
        tenant_id: m.tenant_id,
        owner_user_id: m.owner_user_id,
        name: m.name.clone(),
        description: m.description.clone(),
        system_prompt: m.system_prompt.clone(),
        model: m.model.clone(),
        max_turns: m.max_turns,
        max_cost_usd: m.max_cost_usd,
        enabled: m.enabled,
    }
}

/// agent_skill Model → SkillMeta（供 get_def 只读视图）
fn model_to_skill_meta(m: &agent_skill::Model) -> SkillMeta {
    SkillMeta {
        name: m.name.clone(),
        description: m.description.clone(),
        location: format!("{}/SKILL.md", m.base_dir),
        base_dir: m.base_dir.clone(),
        source: SkillSource::from_db_str(&m.source),
        trust: SkillTrustLevel::from_db_str(&m.trust_level),
        enabled: m.enabled,
        version: m.version.clone(),
        author: m.author.clone(),
        owner_user_id: m.owner_user_id,
        visibility: Visibility::from_db_str(&m.visibility).unwrap_or_default(),
    }
}

/// agent_mcp_server Model → McpServerMeta（供 get_def 只读视图）
fn model_to_mcp_meta(m: &agent_mcp_server::Model) -> McpServerMeta {
    McpServerMeta {
        name: m.name.clone(),
        description: m.description.clone(),
        endpoint: m.endpoint.clone(),
        transport: m.transport.clone(),
        auth_type: McpAuthType::from_db_str(&m.auth_type).unwrap_or(McpAuthType::None),
        enabled: m.enabled,
        status: McpServerStatus::from_db_str(&m.status),
        last_error: m.last_error.clone(),
        last_synced_at: m.last_synced_at,
        owner_user_id: m.owner_user_id,
        visibility: Visibility::from_db_str(&m.visibility).unwrap_or_default(),
    }
}

/// agent_skill Model → AgentSkillBrief（轻量摘要，供 agent 列表入口）
fn model_to_skill_brief(m: &agent_skill::Model) -> AgentSkillBrief {
    AgentSkillBrief {
        id: m.id,
        name: m.name.clone(),
        description: m.description.clone(),
        enabled: m.enabled,
    }
}

/// agent_mcp_server Model → AgentMcpBrief（轻量摘要，供 agent 列表入口）
fn model_to_mcp_brief(m: &agent_mcp_server::Model) -> AgentMcpBrief {
    AgentMcpBrief {
        id: m.id,
        name: m.name.clone(),
        description: m.description.clone(),
        endpoint: m.endpoint.clone(),
        enabled: m.enabled,
    }
}