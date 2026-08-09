# 步骤 02：规则数据层

> **依赖**：无
> **改动文件**：`shared/schema/artifact.rs`（新建）、`shared/models/agent_artifact_rule.rs`（新建）、`shared/db/artifact_rule_reader.rs`（新建）、`migration/m20260809_000001_agent_artifact_rules.rs`（新建）、各 `mod.rs` 登记

## 1. ArtifactRule DTO

**文件**：`src/shared/schema/artifact.rs`（新建）

```rust
//! 产物流拦截 DSL 规则 DTO。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// DSL 规则（对应前端用户填表 → gateway 存库 → agent 加载）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactRule {
    /// 匹配条件
    pub match_: MatchCondition,
    /// 输出配置
    pub output: OutputConfig,
}

/// 匹配条件
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchCondition {
    /// 工具名称（ToolStart 时比对）
    pub tool_name: String,
    /// args 字段匹配（键值精确匹配；空 `{}` 表示仅凭 tool_name）
    #[serde(default)]
    pub args: Map<String, Value>,
}

/// 输出配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputConfig {
    /// 自定义事件 type 前缀（如 "artifact-class-plan"）
    pub event_prefix: String,
    /// 流式输出字段名（如 "content"）；为空则只输出 start + end
    pub stream_field: Option<String>,
}
```

> 注意：`match` 是 Rust 关键字，DTO 字段用 `match_` + `#[serde(rename = "match")]`，或在序列化层另做处理。最简方案是直接用 `r#match` 或换个字段名如 `when`。

## 2. sea-orm Entity

**文件**：`src/shared/models/agent_artifact_rule.rs`（新建）

```rust
use crate::shared::models::base;
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "agent_artifact_rules")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub tenant_id: i64,
    pub match_tool_name: String,
    pub match_args: Json,
    pub event_prefix: String,
    pub stream_field: Option<String>,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}
// ... ActiveModel / Relation / ActiveEnum 照现有 Entity 模式
```

使用 `entity_base_with_tenant!` 宏（coding-rule §4）。

## 3. Migration

**文件**：`src/migration/m20260809_000001_agent_artifact_rules.rs`（新建）

```sql
CREATE TABLE agent_artifact_rules (
    id              BIGINT PRIMARY KEY,
    tenant_id       BIGINT NOT NULL,
    match_tool_name VARCHAR(100) NOT NULL,
    match_args      JSONB NOT NULL DEFAULT '{}',
    event_prefix    VARCHAR(200) NOT NULL,
    stream_field    VARCHAR(100),
    enabled         BOOLEAN NOT NULL DEFAULT TRUE,
    created_at      BIGINT NOT NULL,
    updated_at      BIGINT NOT NULL,
    deleted_at      BIGINT
);
CREATE INDEX idx_artifact_rules_tenant ON agent_artifact_rules(tenant_id);
CREATE INDEX idx_artifact_rules_tenant_enabled ON agent_artifact_rules(tenant_id, enabled);
```

在 `migration/mod.rs` 登记 `m20260809_000001_agent_artifact_rules`。

## 4. Reader（查询接口）

**文件**：`src/shared/db/artifact_rule_reader.rs`（新建）

```rust
//! 产物流拦截规则查询。

use crate::shared::db::reader;
use crate::shared::models::agent_artifact_rule;
use crate::shared::schema::artifact::{ArtifactRule, MatchCondition, OutputConfig};
use sea_orm::{DatabaseConnection, EntityTrait, QueryFilter, QueryOrder};

/// 按 tenant_id 查全部启用的规则（agent 启动时调用一次）
pub async fn list_enabled_by_tenant(
    db: &DatabaseConnection,
    tenant_id: i64,
) -> anyhow::Result<Vec<ArtifactRule>> {
    let entities = agent_artifact_rule::Entity::find()
        .filter(agent_artifact_rule::Column::TenantId.eq(tenant_id))
        .filter(agent_artifact_rule::Column::Enabled.eq(true))
        .filter(agent_artifact_rule::Column::DeletedAt.is_null())
        .all(db)
        .await?;

    Ok(entities.into_iter().map(|e| ArtifactRule {
        match_: MatchCondition {
            tool_name: e.match_tool_name,
            args: serde_json::from_value(e.match_args).unwrap_or_default(),
        },
        output: OutputConfig {
            event_prefix: e.event_prefix,
            stream_field: e.stream_field,
        },
    }).collect())
}
```

### 验证点
- Entity 使用 `entity_base_with_tenant!` 宏
- Reader 在 `shared/db/` 下，不引用 `agent` 层（依赖方向合法）
- `mod.rs` 登记：`shared/models/mod.rs`、`shared/schema/mod.rs`、`shared/db/mod.rs`、`migration/mod.rs`
- gateway CRUD 接口（本轮可选，先建表 + reader）
