//! agent_mcp_servers 表高层读写——管理路径专用（CLI / 状态回写），
//! 不属于 LoopEngine 运行时主路径（不经过 checkpoint）。
//!
//! 落位说明（mas-review 结论）：绑定具体 Entity 的高层 store 放应用层
//! （对齐 ConversationContext 先例），shared/db 保持纯泛型 CRUD 不破红线
//! （ARCHITECTURE.md §3.2-4 / coding-rule §1）。

// selfcheck:ignore-coverage

use sea_orm::{ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};

use crate::shared::auth;
use crate::shared::models::agent::agent_mcp_server::{self, Entity as AgentMcpServerEntity};
use crate::shared::models::base;
use crate::shared::schema::mcp::{McpAuthType, McpServerMeta, McpServerStatus, McpTransport};

// ── DB 记录 ↔ 元数据转换 ──────────────────────────────────────

/// DB 记录 → 元数据（auth_secret 剥离，明文不外泄）
fn model_to_meta(m: &agent_mcp_server::Model) -> McpServerMeta {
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
        visibility: crate::shared::schema::agent::Visibility::from_db_str(&m.visibility)
            .unwrap_or_default(),
    }
}

/// 元数据 → ActiveModel（用于 upsert 新建分支）
fn meta_to_active(tenant_id: i64, meta: &McpServerMeta) -> agent_mcp_server::ActiveModel {
    agent_mcp_server::ActiveModel {
        tenant_id: Set(tenant_id),
        name: Set(meta.name.clone()),
        description: Set(meta.description.clone()),
        endpoint: Set(meta.endpoint.clone()),
        transport: Set(meta.transport.to_db_str().to_string()),
        auth_type: Set(meta.auth_type.to_db_str().to_string()),
        auth_secret: Set(None), // 由 upsert_server 单独处理
        enabled: Set(meta.enabled),
        status: Set(meta.status.to_db_str().to_string()),
        last_error: Set(None),
        last_synced_at: Set(None),
        ..Default::default()
    }
}

// ── 高层 CRUD ────────────────────────────────────────────────

/// 按租户列出 server 元数据（含平台级 tenant_id=0；enabled 过滤可选；软删除过滤内置）
pub async fn list_servers(
    db: &DatabaseConnection,
    tenant_id: i64,
    only_enabled: bool,
) -> anyhow::Result<Vec<McpServerMeta>> {
    let mut query = AgentMcpServerEntity::find()
        .filter(agent_mcp_server::Column::DeletedAt.is_null())
        .filter(agent_mcp_server::Column::TenantId.is_in(vec![tenant_id, 0]));
    if only_enabled {
        query = query.filter(agent_mcp_server::Column::Enabled.eq(true));
    }
    let rows = query.all(db).await?;
    let mut metas: Vec<McpServerMeta> = rows.iter().map(model_to_meta).collect();
    metas.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(metas)
}

/// 注册/更新租户 server（name + tenant 幂等：存在则更新元数据）
///
/// `auth_secret` 传入明文，内部加密后落库；None = 不更新密钥
/// `secret_key` 为 AES-256-GCM 主密钥（hex 32 字节）
pub async fn upsert_server(
    db: &DatabaseConnection,
    tenant_id: i64,
    meta: &McpServerMeta,
    auth_secret: Option<&str>,
    secret_key: &str,
) -> anyhow::Result<()> {
    let existing = AgentMcpServerEntity::find()
        .filter(agent_mcp_server::Column::TenantId.eq(tenant_id))
        .filter(agent_mcp_server::Column::Name.eq(&meta.name))
        .filter(agent_mcp_server::Column::DeletedAt.is_null())
        .one(db)
        .await?;

    match existing {
        Some(model) => {
            let mut active: agent_mcp_server::ActiveModel = model.into();
            active.description = Set(meta.description.clone());
            active.endpoint = Set(meta.endpoint.clone());
            active.transport = Set(meta.transport.to_db_str().to_string());
            active.auth_type = Set(meta.auth_type.to_db_str().to_string());
            if let Some(plain) = auth_secret {
                let cipher = auth::encrypt_secret(plain, secret_key)?;
                active.auth_secret = Set(Some(cipher));
            }
            active.enabled = Set(meta.enabled);
            active.updated_at = Set(base::now_millis());
            active.update(db).await?;
        }
        None => {
            let mut active = meta_to_active(tenant_id, meta);
            active.id = Set(base::next_id());
            if let Some(plain) = auth_secret {
                let cipher = auth::encrypt_secret(plain, secret_key)?;
                active.auth_secret = Set(Some(cipher));
            }
            active.created_at = Set(base::now_millis());
            active.updated_at = Set(base::now_millis());
            active.insert(db).await?;
        }
    }
    Ok(())
}

/// 软删除 server
pub async fn delete_server(
    db: &DatabaseConnection,
    tenant_id: i64,
    name: &str,
) -> anyhow::Result<()> {
    let model = AgentMcpServerEntity::find()
        .filter(agent_mcp_server::Column::TenantId.eq(tenant_id))
        .filter(agent_mcp_server::Column::Name.eq(name))
        .filter(agent_mcp_server::Column::DeletedAt.is_null())
        .one(db)
        .await?;
    if let Some(model) = model {
        let mut active: agent_mcp_server::ActiveModel = model.into();
        active.deleted_at = Set(Some(base::now_millis()));
        active.updated_at = Set(base::now_millis());
        active.update(db).await?;
    }
    Ok(())
}

/// 启用/停用 server
pub async fn set_server_enabled(
    db: &DatabaseConnection,
    tenant_id: i64,
    name: &str,
    enabled: bool,
) -> anyhow::Result<()> {
    let model = AgentMcpServerEntity::find()
        .filter(agent_mcp_server::Column::TenantId.eq(tenant_id))
        .filter(agent_mcp_server::Column::Name.eq(name))
        .filter(agent_mcp_server::Column::DeletedAt.is_null())
        .one(db)
        .await?;
    if let Some(model) = model {
        let mut active: agent_mcp_server::ActiveModel = model.into();
        active.enabled = Set(enabled);
        active.updated_at = Set(base::now_millis());
        active.update(db).await?;
    }
    Ok(())
}

/// 装配结果回写（status / last_error / last_synced_at）
pub async fn set_server_status(
    db: &DatabaseConnection,
    tenant_id: i64,
    name: &str,
    status: McpServerStatus,
    last_error: Option<&str>,
    last_synced_at: Option<i64>,
) -> anyhow::Result<()> {
    let model = AgentMcpServerEntity::find()
        .filter(agent_mcp_server::Column::TenantId.eq(tenant_id))
        .filter(agent_mcp_server::Column::Name.eq(name))
        .filter(agent_mcp_server::Column::DeletedAt.is_null())
        .one(db)
        .await?;
    if let Some(model) = model {
        let mut active: agent_mcp_server::ActiveModel = model.into();
        active.status = Set(status.to_db_str().to_string());
        active.last_error = Set(last_error.map(|s| s.to_string()));
        active.last_synced_at = Set(last_synced_at);
        active.updated_at = Set(base::now_millis());
        active.update(db).await?;
    }
    Ok(())
}

/// 读取解密后的密钥（装配注入 Authorization header 用；无认证返回 None）
///
/// `secret_key` 为 AES-256-GCM 主密钥（hex 32 字节）
pub async fn get_decrypted_secret(
    db: &DatabaseConnection,
    tenant_id: i64,
    name: &str,
    secret_key: &str,
) -> anyhow::Result<Option<String>> {
    let model = AgentMcpServerEntity::find()
        .filter(agent_mcp_server::Column::TenantId.eq(tenant_id))
        .filter(agent_mcp_server::Column::Name.eq(name))
        .filter(agent_mcp_server::Column::DeletedAt.is_null())
        .one(db)
        .await?;
    match model {
        Some(m) => match m.auth_secret {
            Some(cipher) => {
                let plain = auth::decrypt_secret(&cipher, secret_key)?;
                Ok(Some(plain))
            }
            None => Ok(None),
        }
        None => Ok(None),
    }
}
