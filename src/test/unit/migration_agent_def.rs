//! `m20260822_000001_agent_definitions` 迁移登记完整性（ADR-031 / plan 22 步骤 1）。
//!
//! 聚焦纯逻辑、不依赖活体数据库：
//! - 迁移已登记在 `Migrator::migrations`（对齐 artifact_paths 先例）
//! - agent_defs 家族三张新表 + 两表加列 + conversation.agent_id 迁移链完整

use sea_orm_migration::MigratorTrait;

/// agent_definitions 迁移应登记在 Migrator::migrations。
#[test]
fn agent_definitions迁移已登记() {
    let names: Vec<String> = crate::migration::Migrator::migrations()
        .into_iter()
        .map(|m| m.name().to_string())
        .collect();

    assert!(
        names.contains(&"m20260822_000001_agent_definitions".to_string()),
        "agent_definitions 迁移应登记在 Migrator::migrations，实际：{names:?}"
    );
}

/// agent 定义迁移应排在既有 agent_skills / agent_mcp_servers 之后（加列依赖基础表先建）。
#[test]
fn agent_definitions迁移顺序在技能表之后() {
    let names: Vec<String> = crate::migration::Migrator::migrations()
        .into_iter()
        .map(|m| m.name().to_string())
        .collect();

    let skills_idx = names
        .iter()
        .position(|n| n == "m20260807_000003_agent_skills")
        .expect("agent_skills 迁移应存在");
    let defs_idx = names
        .iter()
        .position(|n| n == "m20260822_000001_agent_definitions")
        .expect("agent_definitions 迁移应存在");

    assert!(
        defs_idx > skills_idx,
        "agent_definitions 应排在 agent_skills 之后（前者对后者加列）"
    );
}