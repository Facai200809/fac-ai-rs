//! 数据库迁移模块。
//!
//! 基于 sea-orm-migration 框架，支持版本化增量迁移。
//! 迁移历史记录在 `_seaql_migrations` 表中，框架自动追踪已执行的迁移。
//!
//! ## 使用方式
//!
//! ```bash
//! cargo run -- migration        # 执行所有未应用的迁移
//! ```
//!
//! ## 新增迁移
//!
//! Entity 新增字段 / 新增表后，创建迁移脚本：
//! 1. 新建 `m{YYYYMMDD}_{序号}_{描述}.rs`
//! 2. 实现 `MigrationTrait`（`up()` + `down()`）
//! 3. 在 [`Migrator::migrations`] 中追加注册
//!
//! 参考 [`m20260801_000001_initial`]（建表模板）和
//! [`m20260801_000002_add_user_email_phone`]（增量 ALTER 模板）。

pub mod m20260801_000001_initial;
pub mod m20260801_000002_add_user_email_phone;
pub mod m20260801_000003_message_content_to_jsonb;
pub mod m20260804_000001_agent_runtime_tables;
pub mod m20260806_000001_run_snapshots;
pub mod m20260806_000002_resume_decisions;
pub mod m20260807_000001_unlimited_turns_default;
pub mod m20260807_000002_batch_turn_counting;
pub mod m20260807_000003_agent_skills;
pub mod m20260807_000004_agent_mcp_servers;
pub mod m20260809_000001_agent_artifact_rules;
pub mod m20260809_000002_agent_run_jobs;
pub mod m20260816_000001_artifact_paths;
pub mod m20260822_000001_agent_definitions;
pub mod m20260822_000002_mcp_tools_jsonb;
pub mod m20260826_000001_llm_resources;
pub mod m20260826_000002_artifacts_jsonb;
pub mod m20260903_000001_skill_import_jobs;
pub mod m20260908_000001_agent_skills_allowed_tools;
pub mod m20260915_000001_chat_compaction_summaries;
pub mod m20260928_000001_external_user_identities;
pub mod m20260928_000002_tenant_keys;
pub mod m20261104_000001_llm_usage_records;
pub mod m20261104_000002_model_pricing;
pub mod m20261110_000001_ai_interaction_logs;
pub mod m20261110_000002_retire_cost_usd;
pub mod m20261118_000001_knowledge_base;
pub mod m20261119_000001_kb_embedding_model;
pub mod m20261120_000001_kb_dim2048;
pub mod m20261124_000001_kb_hybrid;
pub mod m20261125_000001_kb_kg;

use sea_orm_migration::prelude::*;

/// 迁移注册器。
///
/// sea-orm-migration 框架通过此结构体发现并执行全部迁移。
/// 迁移按声明顺序执行，每个迁移只执行一次（历史记录在 `_seaql_migrations` 表）。
pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20260801_000001_initial::Migration),
            Box::new(m20260801_000002_add_user_email_phone::Migration),
            Box::new(m20260801_000003_message_content_to_jsonb::Migration),
            Box::new(m20260804_000001_agent_runtime_tables::Migration),
            Box::new(m20260806_000001_run_snapshots::Migration),
            Box::new(m20260806_000002_resume_decisions::Migration),
            Box::new(m20260807_000001_unlimited_turns_default::Migration),
            Box::new(m20260807_000002_batch_turn_counting::Migration),
            Box::new(m20260807_000003_agent_skills::Migration),
            Box::new(m20260807_000004_agent_mcp_servers::Migration),
            Box::new(m20260809_000001_agent_artifact_rules::Migration),
            Box::new(m20260809_000002_agent_run_jobs::Migration),
            Box::new(m20260816_000001_artifact_paths::Migration),
            Box::new(m20260822_000001_agent_definitions::Migration),
            Box::new(m20260822_000002_mcp_tools_jsonb::Migration),
            Box::new(m20260826_000001_llm_resources::Migration),
            Box::new(m20260826_000002_artifacts_jsonb::Migration),
            Box::new(m20260903_000001_skill_import_jobs::Migration),
            Box::new(m20260908_000001_agent_skills_allowed_tools::Migration),
            Box::new(m20260915_000001_chat_compaction_summaries::Migration),
            Box::new(m20260928_000001_external_user_identities::Migration),
            Box::new(m20260928_000002_tenant_keys::Migration),
            Box::new(m20261104_000001_llm_usage_records::Migration),
            Box::new(m20261104_000002_model_pricing::Migration),
            Box::new(m20261110_000001_ai_interaction_logs::Migration),
            Box::new(m20261110_000002_retire_cost_usd::Migration),
            Box::new(m20261118_000001_knowledge_base::Migration),
            Box::new(m20261119_000001_kb_embedding_model::Migration),
            Box::new(m20261120_000001_kb_dim2048::Migration),
            Box::new(m20261124_000001_kb_hybrid::Migration),
            Box::new(m20261125_000001_kb_kg::Migration),
        ]
    }
}
