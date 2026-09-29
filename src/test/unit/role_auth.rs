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
    assert!(!role_allows_path(&UserRole::User, "/app-key/list"));
    assert!(!role_allows_path(&UserRole::User, "/app-key/create"));
    assert!(!role_allows_path(&UserRole::User, "/app-key/1/disable"));
}

#[test]
fn 管理员路径_租户管理员放行() {
    assert!(role_allows_path(&UserRole::TenantAdmin, "/user/list"));
    assert!(role_allows_path(&UserRole::TenantAdmin, "/app-key/list"));
    assert!(role_allows_path(&UserRole::TenantAdmin, "/app-key/create"));
}

#[test]
fn 管理员路径_超级管理员放行() {
    assert!(role_allows_path(&UserRole::SuperAdmin, "/group/all"));
    assert!(role_allows_path(&UserRole::SuperAdmin, "/app-key/1/enable"));
}

// ── `/app-key` 的路径命名约束（plan 057-058 步骤 06 设计要点 1）──

#[test]
fn 租户key管理路径_不得叫tenant_key() {
    // `SUPER_ADMIN_PATHS` 含 `/tenant` 且是前缀匹配，判定顺序是
    // PUBLIC → SUPER_ADMIN → ADMIN → 默认放行。
    // 若路径取 `/tenant-key`，它会被超管名单**先吃掉**：
    // 「租户管理员自助签发」这个核心意图静默失效（不报错，只是要求超管）。
    // 本用例把「当前路径名是安全的」钉死——改名即失败。
    assert!(
        role_allows_path(&UserRole::TenantAdmin, "/app-key/create"),
        "租户管理员必须能自助签发本租户 key（决策 13）"
    );
    // 反面对照：若真命名成 /tenant-key，租户管理员会被挡
    assert!(
        !role_allows_path(&UserRole::TenantAdmin, "/tenant-key/create"),
        "反面对照：/tenant-key 前缀会命中超管名单 → 租户管理员被拒（这正是改名理由）"
    );
}

// ── 普通路径默认放行 ──

#[test]
fn 普通路径_任意角色放行() {
    assert!(role_allows_path(&UserRole::User, "/conversation/1"));
    assert!(role_allows_path(&UserRole::User, "/health"));
    assert!(role_allows_path(&UserRole::TenantAdmin, "/auth/login"));
}
