//! agentdef 装配读取——绑定集查询（join 关联表 + 资源表，DB 行 → shared/schema Meta）。
//!
//! 绑定具体 Entity 的高层 store 落 agent 层（对齐 `agent/external/mcp/store.rs` 先例），
//! 不放进 shared/db 泛型层。本模块只读：仅做装配查询，不做任何写（写全在管理路径 gateway）。

// selfcheck:ignore-coverage

use sea_orm::DatabaseConnection;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::shared::models::agent::agent_def::{self, Entity as AgentDefEntity};
use crate::shared::models::agent::agent_mcp_binding::{self, Entity as AgentMcpBindingEntity};
use crate::shared::models::agent::agent_mcp_server::{self, Entity as AgentMcpServerEntity};
use crate::shared::models::agent::agent_skill::{self, Entity as AgentSkillEntity};
use crate::shared::models::agent::agent_skill_binding::{self, Entity as AgentSkillBindingEntity};
use crate::shared::schema::agent::{AgentMeta, Visibility};
use crate::shared::schema::mcp::{McpAuthType, McpServerMeta, McpServerStatus, McpTransport};
use crate::shared::schema::skill::{SkillMeta, SkillSource, SkillTrustLevel};

/// 按 agent_id 读取 agent 定义元数据（软删已过滤；不存在返回 None）
pub async fn load_meta(
    db: &DatabaseConnection,
    agent_id: i64,
) -> anyhow::Result<Option<AgentMeta>> {
    let row = AgentDefEntity::find_by_id(agent_id)
        .filter(agent_def::Column::DeletedAt.is_null())
        .one(db)
        .await?;
    Ok(row.map(|m| model_to_meta(&m)))
}

/// 绑定 skills（跨租户：skill 行不要求 tenant 匹配——市场订阅的原本可能属于其他 owner/tenant）
///
/// 单点失败不阻断：绑定表中的 skill 行被删（不在结果集）→ warn 并跳过该绑定，不影响其余装配。
pub async fn load_bound_skills(
    db: &DatabaseConnection,
    agent_id: i64,
) -> anyhow::Result<Vec<SkillMeta>> {
    let bindings = AgentSkillBindingEntity::find()
        .filter(agent_skill_binding::Column::AgentId.eq(agent_id))
        .filter(agent_skill_binding::Column::DeletedAt.is_null())
        .all(db)
        .await?;
    let skill_ids: Vec<i64> = bindings.iter().map(|b| b.skill_id).collect();
    let bound_count = skill_ids.len();
    if bound_count == 0 {
        return Ok(Vec::new());
    }
    let rows = AgentSkillEntity::find()
        .filter(agent_skill::Column::Id.is_in(skill_ids))
        .filter(agent_skill::Column::DeletedAt.is_null())
        .all(db)
        .await?;
    if rows.len() < bound_count {
        tracing::warn!(
            agent_id,
            bound = bound_count,
            found = rows.len(),
            "绑定 skill 中有原主已删/不可读，已跳过（单点不阻断）"
        );
    }
    Ok(rows.iter().map(model_to_skill_meta).collect())
}

/// 绑定 mcp（仅本租户语义已在绑定校验保证；此处按 mcp_server_id 取行）
pub async fn load_bound_mcps(
    db: &DatabaseConnection,
    agent_id: i64,
) -> anyhow::Result<Vec<McpServerMeta>> {
    let bindings = AgentMcpBindingEntity::find()
        .filter(agent_mcp_binding::Column::AgentId.eq(agent_id))
        .filter(agent_mcp_binding::Column::DeletedAt.is_null())
        .all(db)
        .await?;
    let mcp_ids: Vec<i64> = bindings.iter().map(|b| b.mcp_server_id).collect();
    let bound_count = mcp_ids.len();
    if bound_count == 0 {
        return Ok(Vec::new());
    }
    // 绑定 mcp 仅取 enabled（与租户全量路径 list_servers(.., true) 语义一致：装配只看 enabled，ADR-009）
    let rows = AgentMcpServerEntity::find()
        .filter(agent_mcp_server::Column::Id.is_in(mcp_ids))
        .filter(agent_mcp_server::Column::DeletedAt.is_null())
        .filter(agent_mcp_server::Column::Enabled.eq(true))
        .all(db)
        .await?;
    if rows.len() < bound_count {
        tracing::warn!(
            agent_id,
            bound = bound_count,
            found = rows.len(),
            "绑定 mcp 中有原本已删/不可读，已跳过（单点不阻断）"
        );
    }
    Ok(rows.iter().map(model_to_mcp_meta).collect())
}

// ── DB 记录 → DTO 转换（对齐 gateway 管理路径的转换逻辑，保证两路一致）──

/// agent_def Model → AgentMeta
fn model_to_meta(m: &agent_def::Model) -> AgentMeta {
    AgentMeta {
        id: m.id.into(),
        tenant_id: m.tenant_id.into(),
        owner_user_id: m.owner_user_id.into(),
        name: m.name.clone(),
        description: m.description.clone(),
        system_prompt: m.system_prompt.clone(),
        model_id: m.model_id.into(),
        max_turns: m.max_turns,
        max_cost_usd: m.max_cost_usd,
        enabled: m.enabled,
    }
}

/// agent_skill Model → SkillMeta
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
        owner_user_id: m.owner_user_id.into(),
        visibility: Visibility::from_db_str(&m.visibility).unwrap_or_default(),
    }
}

/// agent_mcp_server Model → McpServerMeta（auth_secret 剥离，明文不外泄）
fn model_to_mcp_meta(m: &agent_mcp_server::Model) -> McpServerMeta {
    McpServerMeta {
        name: m.name.clone(),
        description: m.description.clone(),
        endpoint: m.endpoint.clone(),
        transport: McpTransport::from_db_str(&m.transport),
        auth_type: McpAuthType::from_db_str(&m.auth_type).unwrap_or(McpAuthType::None),
        enabled: m.enabled,
        status: McpServerStatus::from_db_str(&m.status),
        last_error: m.last_error.clone(),
        last_synced_at: m.last_synced_at,
        owner_user_id: m.owner_user_id.into(),
        visibility: Visibility::from_db_str(&m.visibility).unwrap_or_default(),
    }
}