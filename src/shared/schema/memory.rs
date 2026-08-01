//! 记忆模块 DTO。
//!
//! `models/memory` 中 cold / warm / hot 三张表字段完全相同，
//! DTO 层统一为 `MemoryRecord`，用 `MemoryZone` 区分存储区域。
//!
//! 同时保留原有的 `MemoryEntry` / `MemoryCategory`（agent 运行时抽象类型）。

use serde::{Deserialize, Serialize};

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
#[derive(Debug, Clone, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: i64,
    pub tenant_id: i64,
    pub zone: MemoryZone,
    pub entity_id: i64,
    pub entity_type: String,
    pub key: String,
    pub value: String,
    pub created_at: i64,
    pub updated_at: i64,
}
