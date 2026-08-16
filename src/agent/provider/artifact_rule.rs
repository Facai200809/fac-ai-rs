//! 产物流拦截规则查询。
//!
//! ⚠️ [DEPRECATED（ADR-028，2026-08-16）]：三段式产物事件机制已被 ADR-028 取代——
//! 产物改走 media 路径 + 单发 artifact-file-written 事件。本加载入口**保留不删**
//! （可回退），但 agent 启动时不再调用（agent/mod.rs / repl.rs 直连 RedisStreamSink）。
//! `agent_artifact_rules` 表数据保留；`shared/schema/artifact.rs` 的 `ArtifactRule` DTO
//! 属 shared 数据定义、表契约仍在，不加废弃标记。

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};

use crate::shared::models::agent::agent_artifact_rule::{self, Entity as ArtifactRuleEntity};
use crate::shared::schema::artifact::{ArtifactRule, MatchCondition, OutputConfig};

/// 按 tenant_id 查全部启用的规则（agent 启动时调用一次）
///
/// ⚠️ [DEPRECATED（ADR-028）]：三段式产物事件机制已废弃，agent 启动时不再调用。
///
/// 过滤：tenant_id 精确匹配 + enabled = true + 未软删除。
/// 返回 DTO 列表（不含数据库字段），供 ArtifactProcessor 编译。
#[deprecated = "ADR-028 已废弃三段式产物事件机制，代码保留供回退"]
pub async fn list_enabled_by_tenant(
    db: &DatabaseConnection,
    tenant_id: i64,
) -> anyhow::Result<Vec<ArtifactRule>> {
    let entities = ArtifactRuleEntity::find()
        .filter(agent_artifact_rule::Column::TenantId.eq(tenant_id))
        .filter(agent_artifact_rule::Column::Enabled.eq(true))
        .filter(agent_artifact_rule::Column::DeletedAt.is_null())
        .all(db)
        .await?;

    Ok(entities
        .into_iter()
        .map(|e| ArtifactRule {
            match_: MatchCondition {
                tool_name: e.match_tool_name,
                args: serde_json::from_value(e.match_args).unwrap_or_default(),
            },
            output: OutputConfig {
                event_prefix: e.event_prefix,
                stream_field: e.stream_field,
            },
        })
        .collect())
}
