//! 系统模块 DTO。
//!
//! 与 `models/system` 的 DB Entity 一一对应，但：
//! - 剥离 `deleted_at`（内部软删字段，不对外暴露）
//! - `User` 剥离 `password_hash`（敏感信息）
//! - 保留 `id` / `tenant_id` / `created_at` / `updated_at`（雪花 ID + 毫秒时间戳）

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::shared::schema::model_dto;

// ── 用户角色（静态三角色模型） ──

/// 用户角色枚举。
///
/// 当前系统不使用 RBAC 权限表，角色固定为三种：
/// - [`UserRole::SuperAdmin`]：超级管理员（跨租户平台管理）
/// - [`UserRole::TenantAdmin`]：租户管理员（租户内管理）
/// - [`UserRole::User`]：普通用户
///
/// 数据库中以 `snake_case` 字符串存储（`super_admin` / `tenant_admin` / `user`）。
/// 未来引入完整 RBAC 时，只需替换鉴权中间件，handler 层零改动。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    SuperAdmin,
    TenantAdmin,
    User,
}

impl UserRole {
    /// 从数据库字符串解析为角色枚举，未知值回退为普通用户。
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "super_admin" => Self::SuperAdmin,
            "tenant_admin" => Self::TenantAdmin,
            _ => Self::User,
        }
    }

    /// 转为数据库存储字符串。
    pub fn to_db_str(self) -> &'static str {
        match self {
            Self::SuperAdmin => "super_admin",
            Self::TenantAdmin => "tenant_admin",
            Self::User => "user",
        }
    }
}

impl std::fmt::Display for UserRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_db_str())
    }
}

// ── 系统级 DTO（非 DB 映射） ──

/// 系统健康检查响应
#[derive(Debug, Clone, Serialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
}

/// 系统信息
#[derive(Debug, Clone, Serialize)]
pub struct SystemInfo {
    pub version: String,
    pub uptime_seconds: u64,
    pub feature_flags: Vec<String>,
}

// ── DB 映射 DTO ──

/// 租户（根实体，无 tenant_id）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Tenant {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    pub name: String,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
}
model_dto!(Tenant, crate::shared::models::system::tenant::Model, {
    id, name, status, created_at, updated_at
});

/// 用户（不含 password_hash）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct User {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub tenant_id: i64,
    pub username: String,
    pub role: UserRole,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub display_name: Option<String>,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_opt_snowflake_id")]
    #[schema(value_type = Option<String>)]
    pub group_id: Option<i64>,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<crate::shared::models::system::user::Model> for User {
    fn from(m: crate::shared::models::system::user::Model) -> Self {
        User {
            id: m.id,
            tenant_id: m.tenant_id,
            username: m.username,
            role: UserRole::from_db_str(&m.role),
            email: m.email,
            phone: m.phone,
            display_name: m.display_name,
            group_id: m.group_id,
            status: m.status,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

// ── 认证 DTO ──

/// 登录请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

/// 登录响应
#[derive(Debug, Serialize, ToSchema)]
pub struct LoginResponse {
    /// JWT 访问令牌
    pub token: String,
    /// 令牌有效期（秒）
    pub expires_in: i64,
    /// 当前用户信息（不含敏感字段）
    pub user: User,
}

/// 用户组（用于群体记忆，如家庭 / 班级 / 开发小组）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Group {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub tenant_id: i64,
    pub name: String,
    pub description: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}
model_dto!(Group, crate::shared::models::system::group::Model, {
    id, tenant_id, name, description, created_at, updated_at
});

/// 访问日志
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AccessLog {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub tenant_id: i64,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub user_id: i64,
    pub method: String,
    pub path: String,
    pub status_code: i32,
    pub ip: String,
    pub duration_ms: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}
model_dto!(AccessLog, crate::shared::models::system::access_log::Model, {
    id, tenant_id, user_id, method, path, status_code, ip, duration_ms, created_at, updated_at
});

/// 智能体日志
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AgentLog {
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub id: i64,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub tenant_id: i64,
    #[serde(serialize_with = "crate::shared::schema::serde_helpers::serialize_snowflake_id")]
    #[schema(value_type = String)]
    pub conversation_id: i64,
    pub level: String,
    pub module: String,
    pub message: String,
    pub created_at: i64,
    pub updated_at: i64,
}
model_dto!(AgentLog, crate::shared::models::system::agent_log::Model, {
    id, tenant_id, conversation_id, level, module, message, created_at, updated_at
});

// ── API 请求 / 响应 DTO ──

/// 创建租户请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateTenantRequest {
    pub name: String,
    pub status: String,
}

/// 更新租户请求（所有字段可选，未提供的不更新）
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateTenantRequest {
    pub name: Option<String>,
    pub status: Option<String>,
}

/// 创建用户请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateUserRequest {
    pub username: String,
    pub password: String,
    pub role: UserRole,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub display_name: Option<String>,
    pub group_id: Option<i64>,
    pub status: String,
}

/// 更新用户请求（所有字段可选，未提供的不更新）
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateUserRequest {
    pub password: Option<String>,
    pub role: Option<UserRole>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub display_name: Option<String>,
    pub group_id: Option<i64>,
    pub status: Option<String>,
}

/// 变更用户租户绑定请求（仅超级管理员，跨租户平台操作）。
///
/// 仅修改 `tenant_id`，不涉及角色等其它字段（角色仍走 `PUT /user/{id}` 单独设置）。
/// `user_id` / `tenant_id` 收雪花 ID 字符串（前端 JS 无法精确表示 19 位 i64，见 ADR-015），
/// 由 handler 内部解析为 i64 再落库查询。
#[derive(Debug, Deserialize, ToSchema)]
pub struct RebindUserRequest {
    pub user_id: String,
    pub tenant_id: String,
}

/// 创建用户组请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateGroupRequest {
    pub name: String,
    pub description: Option<String>,
}

/// 更新用户组请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateGroupRequest {
    pub name: Option<String>,
    pub description: Option<String>,
}

/// 创建访问日志请求
///
/// 不含 `user_id`——归属用户由 JWT `AuthUser.user_id` 自动填充（ADR-016）。
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateAccessLogRequest {
    pub method: String,
    pub path: String,
    pub status_code: i32,
    pub ip: String,
    pub duration_ms: Option<i64>,
}

/// 更新访问日志请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateAccessLogRequest {
    pub method: Option<String>,
    pub path: Option<String>,
    pub status_code: Option<i32>,
    pub ip: Option<String>,
    pub duration_ms: Option<i64>,
}

/// 创建智能体日志请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateAgentLogRequest {
    pub conversation_id: i64,
    pub level: String,
    pub module: String,
    pub message: String,
}

/// 更新智能体日志请求
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateAgentLogRequest {
    pub level: Option<String>,
    pub module: Option<String>,
    pub message: Option<String>,
}
