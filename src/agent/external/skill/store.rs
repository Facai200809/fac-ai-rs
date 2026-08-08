//! agent 侧技能存储访问——管理路径（CLI / 上传）专用。
//!
//! 高层函数组合 `shared::models::agent::agent_skill` Entity 与
//! `shared::db` 泛型 CRUD（`reader` / `operator`），不暴露 sea-orm 细节。
//! 属管理路径，不经 LoopEngine 运行时（不触碰 coding-rule §10.1 checkpoint 红线）。

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};

use crate::shared::models::agent::agent_skill::{self, Entity as AgentSkillEntity};
use crate::shared::schema::skill::{SkillMeta, SkillSource, SkillTrustLevel};

/// skill 元数据 → DB 记录（source/trust 序列化为 snake_case 字符串）
fn meta_to_active(
    tenant_id: i64,
    meta: &SkillMeta,
) -> agent_skill::ActiveModel {
    agent_skill::ActiveModel {
        tenant_id: Set(tenant_id),
        name: Set(meta.name.clone()),
        description: Set(meta.description.clone()),
        base_dir: Set(meta.base_dir.clone()),
        source: Set(source_str(meta.source)),
        trust_level: Set(trust_str(meta.trust)),
        version: Set(meta.version.clone()),
        author: Set(meta.author.clone()),
        enabled: Set(meta.enabled),
        ..Default::default()
    }
}

/// DB 记录 → SkillMeta（location 由 base_dir 派生）
fn model_to_meta(m: &agent_skill::Model) -> SkillMeta {
    SkillMeta {
        name: m.name.clone(),
        description: m.description.clone(),
        location: format!("{}/SKILL.md", m.base_dir),
        base_dir: m.base_dir.clone(),
        source: parse_source(&m.source),
        trust: parse_trust(&m.trust_level),
        enabled: m.enabled,
        version: m.version.clone(),
        author: m.author.clone(),
    }
}

fn parse_source(s: &str) -> SkillSource {
    match s {
        "builtin" => SkillSource::Builtin,
        "remote" => SkillSource::Remote,
        _ => SkillSource::Tenant,
    }
}

fn parse_trust(s: &str) -> SkillTrustLevel {
    match s {
        "high" => SkillTrustLevel::High,
        "low" => SkillTrustLevel::Low,
        _ => SkillTrustLevel::Medium,
    }
}

/// 按租户列出技能元数据（含平台级 tenant_id=0；enabled 过滤可选）
pub async fn list_skills(
    db: &DatabaseConnection,
    tenant_id: i64,
    only_enabled: bool,
) -> anyhow::Result<Vec<SkillMeta>> {
    let mut filter = AgentSkillEntity::find()
        .filter(agent_skill::Column::DeletedAt.is_null())
        .filter(agent_skill::Column::TenantId.is_in(vec![tenant_id, 0]));
    if only_enabled {
        filter = filter.filter(agent_skill::Column::Enabled.eq(true));
    }
    let rows = filter.all(db).await?;
    let mut metas: Vec<SkillMeta> = rows.iter().map(model_to_meta).collect();
    metas.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(metas)
}

/// 注册/更新租户技能（name + tenant 幂等：存在则更新元数据）
pub async fn upsert_skill(
    db: &DatabaseConnection,
    tenant_id: i64,
    meta: &SkillMeta,
) -> anyhow::Result<()> {
    let existing = AgentSkillEntity::find()
        .filter(agent_skill::Column::TenantId.eq(tenant_id))
        .filter(agent_skill::Column::Name.eq(&meta.name))
        .filter(agent_skill::Column::DeletedAt.is_null())
        .one(db)
        .await?;
    match existing {
        Some(model) => {
            let mut active: agent_skill::ActiveModel = model.into();
            active.description = Set(meta.description.clone());
            active.base_dir = Set(meta.base_dir.clone());
            active.source = Set(source_str(meta.source));
            active.trust_level = Set(trust_str(meta.trust));
            active.version = Set(meta.version.clone());
            active.author = Set(meta.author.clone());
            active.enabled = Set(meta.enabled);
            crate::shared::db::operator::save(db, active).await?;
        }
        None => {
            crate::shared::db::operator::insert(db, meta_to_active(tenant_id, meta)).await?;
        }
    }
    Ok(())
}

fn source_str(s: SkillSource) -> String {
    match s {
        SkillSource::Builtin => "builtin".into(),
        SkillSource::Tenant => "tenant".into(),
        SkillSource::Remote => "remote".into(),
    }
}

fn trust_str(t: SkillTrustLevel) -> String {
    match t {
        SkillTrustLevel::High => "high".into(),
        SkillTrustLevel::Medium => "medium".into(),
        SkillTrustLevel::Low => "low".into(),
    }
}

/// 软删除技能（元数据删、沙箱目录保留——审计追溯需要留痕）
pub async fn delete_skill(db: &DatabaseConnection, tenant_id: i64, name: &str) -> anyhow::Result<()> {
    let Some(model) = AgentSkillEntity::find()
        .filter(agent_skill::Column::TenantId.eq(tenant_id))
        .filter(agent_skill::Column::Name.eq(name))
        .filter(agent_skill::Column::DeletedAt.is_null())
        .one(db)
        .await?
    else {
        anyhow::bail!("技能不存在：{name}（tenant={tenant_id}）");
    };
    let active: agent_skill::ActiveModel = model.into();
    crate::shared::db::operator::soft_delete(db, active).await?;
    Ok(())
}

/// 启用/停用技能
pub async fn set_skill_enabled(
    db: &DatabaseConnection,
    tenant_id: i64,
    name: &str,
    enabled: bool,
) -> anyhow::Result<()> {
    let Some(model) = AgentSkillEntity::find()
        .filter(agent_skill::Column::TenantId.eq(tenant_id))
        .filter(agent_skill::Column::Name.eq(name))
        .filter(agent_skill::Column::DeletedAt.is_null())
        .one(db)
        .await?
    else {
        anyhow::bail!("技能不存在：{name}（tenant={tenant_id}）");
    };
    let mut active: agent_skill::ActiveModel = model.into();
    active.enabled = Set(enabled);
    crate::shared::db::operator::save(db, active).await?;
    Ok(())
}

/// 汇总技能元数据：内置目录 + 租户目录 + workspace 目录 + DB 记录合并（加载全部可用技能）
///
/// 合并按来源分层（低 → 高）：内置(0) < 租户(1) < 远程(2)；
/// 同层冲突 DB 记录胜出（启用状态以 DB 为准），低层 DB 记录（如平台登记的内置行）
/// 不覆盖高层目录扫描（租户目录覆盖内置、workspace 覆盖租户的 shadow 语义保持）。
/// `db` 为 None 时仅返回目录扫描结果（纯内存模式）。
/// `trust_workspace`：是否信任并加载 `{workspace}/.agents/skills/`（安全默认关）。
pub async fn load_all_skills(
    db: Option<&DatabaseConnection>,
    tenant_id: i64,
    skills_root: &std::path::Path,
    trust_workspace: bool,
) -> anyhow::Result<Vec<SkillMeta>> {
    // 1. 目录扫描（内置 + 租户 + workspace）
    let builtin_root = skills_root.join("builtin");
    let mut scanned = super::loader::scan_skills(&builtin_root).await;
    scanned.extend(super::loader::scan_tenant_dir(skills_root, tenant_id).await);
    if trust_workspace {
        if let Some(workspace) = skills_root.parent() {
            scanned.extend(super::loader::scan_workspace_dir(workspace, true).await);
        }
    }

    // 2. 内置种子登记到平台级（tenant=0）：DB 是元数据唯一真相源（plan 08 步骤 7 设计要点 1），
    //    CLI list / 多实例展示一致；upsert 幂等
    let mut db_rows: Vec<SkillMeta> = Vec::new();
    if let Some(db) = db {
        for p in &scanned {
            if p.meta.source == SkillSource::Builtin {
                upsert_skill(db, 0, &p.meta).await?;
            }
        }
        // 3. DB 记录（tenant=0 平台级 + 当前租户）
        db_rows = list_skills(db, tenant_id, false).await?;
    }

    Ok(merge_skill_metas(scanned.into_iter().map(|p| p.meta).collect(), db_rows))
}

/// 按优先级合并技能元数据（低 → 高）：内置(0) < 租户(1) < 远程(2)，后写覆盖同层
///
/// `db_rows` 与 `scanned` 同层冲突时 DB 胜出（启用状态以 DB 为准）；
/// 低层 DB 记录（如平台登记的内置行）不覆盖高层目录扫描（租户目录覆盖内置的语义保持）。
pub fn merge_skill_metas(scanned: Vec<SkillMeta>, db_rows: Vec<SkillMeta>) -> Vec<SkillMeta> {
    let mut merged: std::collections::HashMap<String, SkillMeta> = scanned
        .into_iter()
        .map(|m| (m.name.clone(), m))
        .collect();
    for row in db_rows {
        match merged.get(&row.name) {
            Some(current) if source_tier(&row) < source_tier(current) => {}
            _ => {
                merged.insert(row.name.clone(), row);
            }
        }
    }
    let mut metas: Vec<SkillMeta> = merged.into_values().collect();
    metas.sort_by(|a, b| a.name.cmp(&b.name));
    metas
}

/// 来源优先级（低 → 高）：内置 < 租户 < 远程
fn source_tier(m: &SkillMeta) -> u8 {
    match m.source {
        SkillSource::Builtin => 0,
        SkillSource::Tenant => 1,
        SkillSource::Remote => 2,
    }
}
