//! 管理面用户过滤项折算（ADR-066 决策 1 / 2）。
//!
//! 纯逻辑测试：`admin_scope_filters` 声明 → `FilterItem` 序列。
//! 断言恒定条件（软删 / 影子身份）对全角色生效，租户与角色隔离条件仅对
//! `TenantAdmin` 生成、`SuperAdmin` 豁免。

use crate::gateway::handler::business::user::admin_scope_filters;
use crate::gateway::middleware::jwt::AuthUser;
use crate::shared::schema::common::{FilterFunc, FilterItem, FilterValue};
use crate::shared::schema::system::UserRole;

/// 测试身份：tenant = 7 / user = 11。
fn auth(role: UserRole) -> AuthUser {
    AuthUser {
        user_id: 11,
        tenant_id: 7,
        username: "tester".into(),
        role,
    }
}

/// 断言过滤项中存在 `(field, func, 期望值)` 条件（FilterValue 无 PartialEq，走匹配）。
fn assert_has(filters: &[FilterItem], field: &str, func: FilterFunc, expected: Option<FilterValue>) {
    let hit = filters.iter().any(|f| {
        f.field == field && std::mem::discriminant(&f.func) == std::mem::discriminant(&func) && {
            match (&f.value, &expected) {
                (Some(FilterValue::Int(a)), Some(FilterValue::Int(b))) => a == b,
                (Some(FilterValue::String(a)), Some(FilterValue::String(b))) => a == b,
                (None, None) => true,
                _ => false,
            }
        }
    });
    assert!(
        hit,
        "应存在条件 field={field} func={func:?} value={expected:?}，实际 {filters:?}"
    );
}

#[test]
fn 恒定条件_软删与影子身份_全角色生效() {
    for role in [UserRole::User, UserRole::TenantAdmin, UserRole::SuperAdmin] {
        let filters = admin_scope_filters(&auth(role));
        assert_has(&filters, "deleted_at", FilterFunc::NULL, None);
        assert_has(
            &filters,
            "kind",
            FilterFunc::EQ,
            Some(FilterValue::String("platform".to_string())),
        );
    }
}

#[test]
fn 租户管理员_追加本租户与仅普通用户条件() {
    let filters = admin_scope_filters(&auth(UserRole::TenantAdmin));
    assert_has(&filters, "tenant_id", FilterFunc::EQ, Some(FilterValue::Int(7)));
    assert_has(
        &filters,
        "role",
        FilterFunc::EQ,
        Some(FilterValue::String("user".to_string())),
    );
}

#[test]
fn 超管_无租户与角色限制() {
    let filters = admin_scope_filters(&auth(UserRole::SuperAdmin));
    assert_eq!(
        filters.len(),
        2,
        "SuperAdmin 只应保留软删 + 影子身份两条恒定条件：{filters:?}"
    );
    assert!(
        !filters.iter().any(|f| f.field == "tenant_id"),
        "SuperAdmin 跨租户全量，不得产生租户条件（ADR-066 决策 1）"
    );
    assert!(
        !filters.iter().any(|f| f.field == "role"),
        "SuperAdmin 可管理所有角色，不得产生角色条件"
    );
}

#[test]
fn 普通用户_同样被租户隔离兜底() {
    // role_auth 已在路径层拦截普通用户，但 handler 侧仍按非超管兜底，
    // 与中间件互为纵深（ADR-066 决策 1 的「非超管即锁本租户」语义）
    let filters = admin_scope_filters(&auth(UserRole::User));
    assert!(filters.iter().any(|f| f.field == "tenant_id"));
    assert!(filters.iter().any(|f| f.field == "role"));
}
