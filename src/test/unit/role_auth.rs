//! `gateway::middleware::auth` 模块测试——角色鉴权（role_allows_path）路径白名单逻辑。
//!
//! 直接测纯函数 `role_allows_path`（中间件本体仅做 Request/Response 适配）：
//! - 超级管理员路径（/tenant）仅 SuperAdmin 放行
//! - 管理员路径（/user 等）SuperAdmin / TenantAdmin 放行
//! - 普通路径默认放行

use crate::gateway::middleware::auth::role_allows_path;
use crate::shared::schema::system::UserRole;

// ── 超级管理员专属路径（/tenant）──

#[test]
fn 超级管理员路径_普通用户拒绝() {
    assert!(!role_allows_path(&UserRole::User, "/tenant/1"));
}

#[test]
fn 超级管理员路径_租户管理员拒绝() {
    assert!(!role_allows_path(&UserRole::TenantAdmin, "/tenant/1"));
}

#[test]
fn 超级管理员路径_超级管理员放行() {
    assert!(role_allows_path(&UserRole::SuperAdmin, "/tenant/1"));
}

// ── 管理员路径（/user /group /access-log /agent-log）──

#[test]
fn 管理员路径_普通用户拒绝() {
    assert!(!role_allows_path(&UserRole::User, "/user/list"));
    assert!(!role_allows_path(&UserRole::User, "/group/all"));
    assert!(!role_allows_path(&UserRole::User, "/access-log"));
    assert!(!role_allows_path(&UserRole::User, "/agent-log"));
}

#[test]
fn 管理员路径_租户管理员放行() {
    assert!(role_allows_path(&UserRole::TenantAdmin, "/user/list"));
}

#[test]
fn 管理员路径_超级管理员放行() {
    assert!(role_allows_path(&UserRole::SuperAdmin, "/group/all"));
}

// ── 普通路径默认放行 ──

#[test]
fn 普通路径_任意角色放行() {
    assert!(role_allows_path(&UserRole::User, "/conversation/1"));
    assert!(role_allows_path(&UserRole::User, "/health"));
    assert!(role_allows_path(&UserRole::TenantAdmin, "/auth/login"));
}
