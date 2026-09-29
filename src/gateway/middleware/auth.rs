//! 角色鉴权中间件。
//!
//! ## 设计目标
//!
//! 当前系统只有三个固定角色（超级管理员 / 租户管理员 / 普通用户），没有 RBAC 权限表。
//! 用一个**路径白名单**做粗粒度权限控制，避免在 handler 里散落 `role == "admin"` 硬编码。
//!
//! ## 机制
//!
//! 中间件逻辑：
//! 1. 从请求扩展提取 `AuthUser`（由 [`jwt_auth`](super::jwt::jwt_auth) 注入）
//! 2. 公开路径无 `AuthUser` → 直接放行
//! 3. 命中 [`SUPER_ADMIN_PATHS`] 且角色非超级管理员 → 403 Forbidden
//! 4. 命中 [`ADMIN_PATHS`] 且角色非管理员（超级管理员或租户管理员）→ 403 Forbidden
//! 5. 未命中任何白名单 → 默认放行（普通用户路由）
//!
//! ## 为什么这样设计
//!
//! - **零 handler 侵入**：handler 内部不关心角色，只处理业务逻辑
//! - **集中管控**：所有权限规则在一个文件内，一目了然
//! - **后期切换成本低**：引入 RBAC 时，只需把此中间件替换为基于 `role_permission` 表的
//!   细粒度鉴权，handler 层零改动

use axum::http::{Request, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use crate::gateway::middleware::jwt::AuthUser;
use crate::shared::schema::system::UserRole;

/// 超级管理员专属路径前缀（仅超级管理员可访问）。
/// `pub(crate)`：供 `spec_auth::annotate_auth` 读取（仅可见性变更，运行时行为不变）。
pub(crate) const SUPER_ADMIN_PATHS: &[&str] = &[
    "/llm",   // LLM 资源管理（provider/model 详读写，ADR-033 仅超管）
    "/tenant", // 租户管理（跨租户平台级操作）
];

/// 管理员路径前缀（超级管理员 + 租户管理员可访问）。
/// `pub(crate)`：供 `spec_auth::annotate_auth` 读取（仅可见性变更，运行时行为不变）。
pub(crate) const ADMIN_PATHS: &[&str] = &[
    "/user",       // 用户管理
    "/group",      // 用户组管理
    "/access-log", // 访问日志
    "/agent-log",  // 智能体日志
    // 租户外部应用 key 管理（ADR-057 决策 13）。
    // 漏登记的后果是「任何登录用户都能给自己签发租户 key」
    // ——注意 /app-key 而非 /tenant-key：/tenant 在 SUPER_ADMIN_PATHS 里且为前缀匹配。
    "/app-key",
];

/// 角色鉴权中间件（axum `from_fn` 风格）。
///
/// 在 [`jwt_auth`](super::jwt::jwt_auth) 之后执行，基于路径前缀做粗粒度权限控制。
/// 公开路径（无 `AuthUser`）直接放行，由 `jwt_auth` 白名单保证安全。
pub async fn role_auth(req: Request<axum::body::Body>, next: Next) -> Result<Response, StatusCode> {
    let path = req.uri().path().to_owned();

    // 尝试获取已认证用户（公开路径无 AuthUser，直接放行）
    let role = req.extensions().get::<AuthUser>().map(|u| u.role);

    let Some(role) = role else {
        return Ok(next.run(req).await);
    };

    if !role_allows_path(&role, &path) {
        return Err(StatusCode::FORBIDDEN);
    }

    Ok(next.run(req).await)
}

/// 路径鉴权判定：当前角色是否允许访问该路径（`false` = 403 Forbidden）。
///
/// 抽为纯函数便于单测（中间件本体只做 Request/Response 适配，`pub(crate)` 暴露给
/// `src/test/unit/role_auth.rs`）。规则对应 `agent-contract.md` / 模块顶部设计说明：
/// - `/tenant`（超级管理员专属）→ 仅 `SuperAdmin`
/// - `/user` `/group` `/access-log` `/agent-log`（管理员路径）→ `SuperAdmin` / `TenantAdmin`
/// - 其余路径默认放行
pub(crate) fn role_allows_path(role: &UserRole, path: &str) -> bool {
    // 超级管理员专属路径检查
    if SUPER_ADMIN_PATHS.iter().any(|p| path.starts_with(p)) {
        return role == &UserRole::SuperAdmin;
    }

    // 管理员路径检查
    if ADMIN_PATHS.iter().any(|p| path.starts_with(p)) {
        return matches!(role, UserRole::SuperAdmin | UserRole::TenantAdmin);
    }

    true
}
