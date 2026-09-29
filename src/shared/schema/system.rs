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

// ── 身份来源（平台 / 外部影子身份） ──

/// 身份来源枚举（ADR-058 决策 2 / 3）。
///
/// 与 [`UserRole`] **正交**：`kind` 回答「这个身份由谁签发」，`role` 回答「权限多大」。
/// 外部身份恒为 `kind = External` + `role = User`，两条约束各自独立生效——
/// `kind` 管登录禁用与管理端可见性，`role` 管管理面路径拦截。
///
/// 数据库中以 `snake_case` 字符串存储（`platform` / `external`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserKind {
    /// 平台用户：由 FacAI 自己签发（管理面创建 / 注册）
    Platform,
    /// 外部身份：由外部平台声明，FacAI 建影子行承载（ADR-058 决策 1）
    External,
}

impl UserKind {
    /// 从数据库字符串解析，未知值回退为平台用户（存量行语义）。
    ///
    /// 与 [`UserRole::from_db_str`] 的「未知回退 `User`」策略一致——**默认更严**：
    /// 外部身份是少数派，兜底成平台用户不会意外放大权限。
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "external" => Self::External,
            _ => Self::Platform,
        }
    }

    /// 转为数据库存储字符串。
    pub fn to_db_str(self) -> &'static str {
        match self {
            Self::Platform => "platform",
            Self::External => "external",
        }
    }
}

impl std::fmt::Display for UserKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_db_str())
    }
}

// ── 租户 key 状态 ──

/// 租户 key 状态（ADR-057 决策 2：可独立启用 / 禁用 / 轮换）。
///
/// 与 [`UserKind`] 同构：DB 存 `snake_case` 字符串，未知值回退为 `Disabled`
/// ——**兜底更严**（未知状态视为不可用，而非放行）。这一点与 `UserRole` / `UserKind`
/// 的「未知回退到较低权限」策略一致：认证链路上的未知值必须往「拒绝」一侧倒。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyStatus {
    /// 可用
    Active,
    /// 已禁用（泄露 / 废弃处置，ADR-057 决策 14 的唯一下线手段）
    Disabled,
}

impl KeyStatus {
    /// 从数据库字符串解析，未知值回退为 [`KeyStatus::Disabled`]（fail-closed）。
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "active" => Self::Active,
            _ => Self::Disabled,
        }
    }

    /// 转为数据库存储字符串。
    pub fn to_db_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Disabled => "disabled",
        }
    }
}

impl std::fmt::Display for KeyStatus {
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
    /// 雪花 ID 类型
    pub id: crate::shared::schema::SnowflakeId,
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
    /// 雪花 ID 类型
    pub id: crate::shared::schema::SnowflakeId,
    /// 雪花 ID 类型
    pub tenant_id: crate::shared::schema::SnowflakeId,
    pub username: String,
    pub role: UserRole,
    /// 身份来源（ADR-058 决策 2）。前端可据此隐藏外部影子身份的管理操作入口。
    pub kind: UserKind,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub display_name: Option<String>,
    /// 所属用户组雪花 ID
    pub group_id: Option<crate::shared::schema::SnowflakeId>,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<crate::shared::models::system::user::Model> for User {
    fn from(m: crate::shared::models::system::user::Model) -> Self {
        User {
            id: m.id.into(),
            tenant_id: m.tenant_id.into(),
            username: m.username,
            role: UserRole::from_db_str(&m.role),
            kind: UserKind::from_db_str(&m.kind),
            email: m.email,
            phone: m.phone,
            display_name: m.display_name,
            group_id: m.group_id.map(Into::into),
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
    /// 雪花 ID 类型
    pub id: crate::shared::schema::SnowflakeId,
    /// 雪花 ID 类型
    pub tenant_id: crate::shared::schema::SnowflakeId,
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
    /// 雪花 ID 类型
    pub id: crate::shared::schema::SnowflakeId,
    /// 雪花 ID 类型
    pub tenant_id: crate::shared::schema::SnowflakeId,
    /// 操作者雪花 ID
    pub user_id: crate::shared::schema::SnowflakeId,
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
    /// 雪花 ID 类型
    pub id: crate::shared::schema::SnowflakeId,
    /// 雪花 ID 类型
    pub tenant_id: crate::shared::schema::SnowflakeId,
    /// 会话雪花 ID
    pub conversation_id: crate::shared::schema::SnowflakeId,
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
    /// 用户组雪花 ID——雪花 ID 类型，接受 string/number（JS 无法精确表示 19 位雪花 ID，见 ADR-015）
    #[serde(default)]
    pub group_id: Option<crate::shared::schema::SnowflakeId>,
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
    /// 用户组雪花 ID——雪花 ID 类型，接受 string/number
    #[serde(default)]
    pub group_id: Option<crate::shared::schema::SnowflakeId>,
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
    /// 会话雪花 ID——雪花 ID 类型，接受 string/number（JS 无法精确表示 19 位雪花 ID，见 ADR-015）
    pub conversation_id: crate::shared::schema::SnowflakeId,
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

// ── 租户 key 管理 DTO（ADR-057 决策 13 / 14 / 16） ──

/// 签发租户 key 请求。
///
/// - `tenant_id`：省略 = 当前租户（`TenantAdmin` 必须省略或等于自身租户）；
///   `SuperAdmin` 可显式指定以实现跨租户签发
/// - `app_id`：省略 = 生成新的；提供 = **复用**本租户已被某把 key 使用过的 `app_id`（轮换路径）
/// - `expires_at`：毫秒时间戳，省略 = 不过期
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateAppKeyRequest {
    /// 目标租户雪花 ID——接受 string/number（ADR-015）
    #[serde(default)]
    pub tenant_id: Option<crate::shared::schema::SnowflakeId>,
    /// 复用的外部应用标识（必须已被本租户的某把 key 使用过；ADR-057 决策 16 禁止自报新值）
    #[serde(default)]
    pub app_id: Option<String>,
    /// 备注名（管理端区分同一 app 下的多把 key）
    #[serde(default)]
    pub name: Option<String>,
    /// 过期时间（毫秒时间戳；省略 = 不过期）
    #[serde(default)]
    pub expires_at: Option<i64>,
}

/// 签发响应——**唯一一次**携带明文 secret（ADR-057 决策 14）。
///
/// 与 [`AppKey`] 分成两个类型而非「一个带 `Option<String> secret` 的类型」：
/// 类型即契约——`AppKey` 结构上不可能带 secret，杜绝「某天在列表里顺手 clone 一下」的错误
/// （与 `ProviderMeta` 不含 `api_key` 的既有做法同构）。
#[derive(Debug, Serialize, ToSchema)]
pub struct AppKeyCreated {
    /// 雪花 ID 类型
    pub id: crate::shared::schema::SnowflakeId,
    /// 雪花 ID 类型
    pub tenant_id: crate::shared::schema::SnowflakeId,
    /// key 标识（明文，随响应下发；不是秘密，但是「是否已签发」是）
    pub key_id: String,
    /// **明文 secret：仅本响应返回一次，此后不可找回**（决策 14）
    pub secret: String,
    /// 外部应用标识（FacAI 生成，决策 16）
    pub app_id: String,
    pub status: KeyStatus,
    pub name: Option<String>,
    /// 过期时间（毫秒时间戳；None = 不过期）
    pub expires_at: Option<i64>,
    pub created_at: i64,
}

/// 列表 / 启用 / 禁用响应（**MUST NOT** 含 `secret` / `secret_hash`）。
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AppKey {
    /// 雪花 ID 类型
    pub id: crate::shared::schema::SnowflakeId,
    /// 雪花 ID 类型
    pub tenant_id: crate::shared::schema::SnowflakeId,
    pub key_id: String,
    pub app_id: String,
    pub status: KeyStatus,
    pub name: Option<String>,
    /// 过期时间（毫秒时间戳；None = 不过期）
    pub expires_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<crate::shared::models::system::tenant_key::Model> for AppKey {
    fn from(m: crate::shared::models::system::tenant_key::Model) -> Self {
        AppKey {
            id: m.id.into(),
            tenant_id: m.tenant_id.into(),
            key_id: m.key_id,
            app_id: m.app_id,
            status: KeyStatus::from_db_str(&m.status),
            name: m.name,
            expires_at: m.expires_at,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

/// 租户 key 列表查询参数。
#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct AppKeyListQuery {
    /// 页码（从 1 开始，默认 1）
    #[serde(default)]
    pub page: Option<u64>,
    /// 每页数量（1-200，默认 20）
    #[serde(default)]
    pub per_page: Option<u64>,
    /// 按 app_id 过滤（同一 app 下的多把 key 归组查看）
    #[serde(default)]
    pub app_id: Option<String>,
    /// 按状态过滤（`active` / `disabled`）
    #[serde(default)]
    pub status: Option<String>,
}
