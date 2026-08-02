//! `UserRole` 枚举单元测试。
//!
//! 聚焦纯逻辑（不依赖活体资源）：
//! - `from_db_str`：数据库字符串 → 枚举（含未知值回退）
//! - `to_db_str`：枚举 → 数据库存储字符串
//! - `Display` trait 实现
//! - serde 序列化 / 反序列化（snake_case）

use serde_json;

use crate::shared::schema::system::UserRole;

// ── from_db_str ──

#[test]
fn from_db_str_超级管理员() {
    assert_eq!(UserRole::from_db_str("super_admin"), UserRole::SuperAdmin);
}

#[test]
fn from_db_str_租户管理员() {
    assert_eq!(UserRole::from_db_str("tenant_admin"), UserRole::TenantAdmin);
}

#[test]
fn from_db_str_普通用户() {
    assert_eq!(UserRole::from_db_str("user"), UserRole::User);
}

#[test]
fn from_db_str_未知值回退为普通用户() {
    assert_eq!(UserRole::from_db_str("unknown"), UserRole::User);
    assert_eq!(UserRole::from_db_str(""), UserRole::User);
}

// ── to_db_str ──

#[test]
fn to_db_str_三种角色映射正确() {
    assert_eq!(UserRole::SuperAdmin.to_db_str(), "super_admin");
    assert_eq!(UserRole::TenantAdmin.to_db_str(), "tenant_admin");
    assert_eq!(UserRole::User.to_db_str(), "user");
}

#[test]
fn from_db_str与to_db_str_双向一致() {
    for original in [UserRole::SuperAdmin, UserRole::TenantAdmin, UserRole::User] {
        let db_str = original.to_db_str();
        let parsed = UserRole::from_db_str(db_str);
        assert_eq!(original, parsed, "双向转换不一致: {db_str}");
    }
}

// ── Display ──

#[test]
fn display_输出与to_db_str一致() {
    for role in [UserRole::SuperAdmin, UserRole::TenantAdmin, UserRole::User] {
        assert_eq!(role.to_string(), role.to_db_str());
    }
}

// ── serde ──

#[test]
fn serde_序列化为snake_case() {
    assert_eq!(
        serde_json::to_string(&UserRole::SuperAdmin).unwrap(),
        r#""super_admin""#
    );
    assert_eq!(
        serde_json::to_string(&UserRole::TenantAdmin).unwrap(),
        r#""tenant_admin""#
    );
    assert_eq!(
        serde_json::to_string(&UserRole::User).unwrap(),
        r#""user""#
    );
}

#[test]
fn serde_反序列化snake_case() {
    let role: UserRole = serde_json::from_str(r#""super_admin""#).unwrap();
    assert_eq!(role, UserRole::SuperAdmin);

    let role: UserRole = serde_json::from_str(r#""tenant_admin""#).unwrap();
    assert_eq!(role, UserRole::TenantAdmin);

    let role: UserRole = serde_json::from_str(r#""user""#).unwrap();
    assert_eq!(role, UserRole::User);
}
