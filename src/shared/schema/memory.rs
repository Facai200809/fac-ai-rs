//! 记忆模块 DTO。
//!
//! `models/memory` 中 cold / warm / hot 三张表字段完全相同，
//! DTO 层统一为 `MemoryRecord`，用 `MemoryZone` 区分存储区域。
//!
//! 同时保留原有的 `MemoryEntry` / `MemoryCategory`（agent 运行时抽象类型）。

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

// ── agent 运行时类型 ──

/// 记忆分类
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryCategory {
    UserPreference,
    ProjectInfo,
    TaskSummary,
    Other,
}

/// 记忆条目（agent 运行时抽象）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub key: String,
    pub value: String,
    pub category: MemoryCategory,
}

// ── DB 映射 DTO ──

/// 记忆存储区域
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MemoryZone {
    Cold,
    Warm,
    Hot,
}

/// 记忆记录（冷 / 温 / 热统一 DTO）
///
/// `entity_id` + `entity_type` 是多态关联：
/// - `entity_type = "user"` → 关联 `sys_users.id`
/// - `entity_type = "group"` → 关联 `sys_groups.id`
///
/// 分层语义：
/// - cold：长期用户画像（`source_conversation_id` 溯源 + `confidence` 置信度）
/// - warm：近期会话摘要（`source_conversation_id` 溯源 + `expires_at` 过期时间）
/// - hot：当前会话临时态（`conversation_id` 绑定当前对话）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MemoryRecord {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub tenant_id: i64,
    pub zone: MemoryZone,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub entity_id: i64,
    pub entity_type: String,
    pub key: String,
    pub value: String,
    /// cold / warm 的来源溯源
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_opt_snowflake_id")]
    #[schema(value_type = Option<String>)]
    pub source_conversation_id: Option<i64>,
    /// cold 的置信度（warm / hot 为 None）
    pub confidence: Option<f64>,
    /// warm 的过期时间（cold / hot 为 None）
    pub expires_at: Option<i64>,
    /// hot 的当前会话绑定（cold / warm 为 None）
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_opt_snowflake_id")]
    #[schema(value_type = Option<String>)]
    pub conversation_id: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<crate::shared::models::memory::cold::Model> for MemoryRecord {
    fn from(m: crate::shared::models::memory::cold::Model) -> Self {
        MemoryRecord {
            id: m.id,
            tenant_id: m.tenant_id,
            zone: MemoryZone::Cold,
            entity_id: m.entity_id,
            entity_type: m.entity_type,
            key: m.key,
            value: m.value,
            source_conversation_id: m.source_conversation_id,
            confidence: Some(m.confidence),
            expires_at: None,
            conversation_id: None,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

impl From<crate::shared::models::memory::warm::Model> for MemoryRecord {
    fn from(m: crate::shared::models::memory::warm::Model) -> Self {
        MemoryRecord {
            id: m.id,
            tenant_id: m.tenant_id,
            zone: MemoryZone::Warm,
            entity_id: m.entity_id,
            entity_type: m.entity_type,
            key: m.key,
            value: m.value,
            source_conversation_id: m.source_conversation_id,
            confidence: None,
            expires_at: m.expires_at,
            conversation_id: None,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

impl From<crate::shared::models::memory::hot::Model> for MemoryRecord {
    fn from(m: crate::shared::models::memory::hot::Model) -> Self {
        MemoryRecord {
            id: m.id,
            tenant_id: m.tenant_id,
            zone: MemoryZone::Hot,
            entity_id: m.entity_id,
            entity_type: m.entity_type,
            key: m.key,
            value: m.value,
            source_conversation_id: None,
            confidence: None,
            expires_at: None,
            conversation_id: m.conversation_id,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

// ── API 请求 / 响应 DTO ──

/// 创建记忆请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateMemoryRequest {
    pub entity_id: i64,
    pub entity_type: String,
    pub key: String,
    pub value: String,
}

/// 更新记忆请求（所有字段可选，未提供的不更新）
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateMemoryRequest {
    pub entity_id: Option<i64>,
    pub entity_type: Option<String>,
    pub key: Option<String>,
    pub value: Option<String>,
}
