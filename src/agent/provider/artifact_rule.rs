//! 产物流拦截规则查询。

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};

use crate::shared::models::agent::agent_artifact_rule::{self, Entity as ArtifactRuleEntity};
use crate::shared::schema::artifact::{ArtifactRule, MatchCondition, OutputConfig};

/// 按 tenant_id 查全部启用的规则（agent 启动时调用一次）
///
/// 过滤：tenant_id 精确匹配 + enabled = true + 未软删除。
/// 返回 DTO 列表（不含数据库字段），供 ArtifactProcessor 编译。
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
