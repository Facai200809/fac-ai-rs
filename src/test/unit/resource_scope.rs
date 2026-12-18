//! 资源归属作用域折算（ADR-059 / plan 59 步骤 05）。
//!
//! 纯逻辑测试：`AuthScopes` 声明 → `FilterItem` 序列的折算，无 IO。
//! 声明顺序的稳定性是「无作用域资源零回归」与「conversation 列表 SQL 条件不变」的前提。
//!
//! 注：`Resource` 的「四类 View 共用同一份作用域」是**编译期**保证
//! （`List` / `Detail` / `Update` / `Delete` 的 `with_scopes` 为模块内私有，
//! 外部只能经 `Resource` 构造），故此处只对作用域单点承载做运行时断言。

use crate::gateway::handler::view::{AuthScopes, Resource};
use crate::gateway::middleware::jwt::AuthUser;
use crate::shared::schema::common::{FilterFunc, FilterValue};
use crate::shared::schema::system::UserRole;

/// 测试身份：tenant = 7 / user = 11。
fn auth() -> AuthUser {
    AuthUser {
        user_id: 11,
        tenant_id: 7,
        username: "tester".into(),
        role: UserRole::User,
    }
}

#[test]
fn 无作用域声明_判定为空且折算无过滤条件() {
    let scopes = AuthScopes::none();
    assert!(scopes.is_empty(), "显式 none 应判定为空作用域");
    assert!(
        scopes.to_filters(&auth()).is_empty(),
        "空作用域折算结果必须为空（register 侧据此完全跳过 apply_filters）"
    );
}

#[test]
fn 租户作用域_折算为租户等值条件() {
    let scopes = AuthScopes::tenant("tenant_id");
    assert!(!scopes.is_empty());

    let filters = scopes.to_filters(&auth());
    assert_eq!(filters.len(), 1);
    assert_eq!(filters[0].field, "tenant_id");
    assert_eq!(filters[0].func, FilterFunc::EQ);
    match filters[0].value.as_ref() {
        Some(FilterValue::Int(v)) => assert_eq!(*v, 7, "取值应来自 auth.tenant_id"),
        other => panic!("租户作用域取值应为 Int(7)，实际 {other:?}"),
    }
}

#[test]
fn 用户作用域_折算为用户等值条件() {
    let scopes = AuthScopes::user("user_id");
    let filters = scopes.to_filters(&auth());
    assert_eq!(filters.len(), 1);
    assert_eq!(filters[0].field, "user_id");
    assert_eq!(filters[0].func, FilterFunc::EQ);
    match filters[0].value.as_ref() {
        Some(FilterValue::Int(v)) => assert_eq!(*v, 11, "取值应来自 auth.user_id"),
        other => panic!("用户作用域取值应为 Int(11)，实际 {other:?}"),
    }
}

#[test]
fn 组合作用域_先租户后用户且顺序稳定() {
    let scopes = AuthScopes::tenant("tenant_id").and_user("user_id");

    let filters = scopes.to_filters(&auth());
    assert_eq!(filters.len(), 2);
    assert_eq!(filters[0].field, "tenant_id", "声明顺序即条件顺序");
    assert_eq!(filters[1].field, "user_id");

    // 多次折算结果一致：条件顺序不得漂移，否则同一资源的 SQL 会在改造前后不一致
    let again = scopes.to_filters(&auth());
    assert_eq!(again.len(), filters.len());
    for (a, b) in filters.iter().zip(again.iter()) {
        assert_eq!(a.field, b.field);
        assert_eq!(a.func, b.func);
    }
}

#[test]
fn 字段名原样保留_供列名运行时解析() {
    let scopes = AuthScopes::user("owner_user_id").and_tenant("org_id");
    let filters = scopes.to_filters(&auth());
    assert_eq!(filters[0].field, "owner_user_id");
    assert_eq!(filters[1].field, "org_id");
}

// ── 管理面租户隔离（ADR-066 决策 1） ──

/// 测试身份：tenant = 7 / user = 11 的租户管理员。
fn tenant_admin_auth() -> AuthUser {
    AuthUser {
        user_id: 11,
        tenant_id: 7,
        username: "tenant-admin".into(),
        role: UserRole::TenantAdmin,
    }
}

/// 测试身份：tenant = 7 / user = 11 的超级管理员。
fn super_admin_auth() -> AuthUser {
    AuthUser {
        user_id: 11,
        tenant_id: 7,
        username: "super-admin".into(),
        role: UserRole::SuperAdmin,
    }
}

#[test]
fn 租户豁免作用域_租户管理员折算为租户条件() {
    let scopes = AuthScopes::tenant_unless_super("tenant_id");

    let filters = scopes.to_filters(&tenant_admin_auth());
    assert_eq!(filters.len(), 1, "TenantAdmin 应产生租户条件");
    assert_eq!(filters[0].field, "tenant_id");
    match filters[0].value.as_ref() {
        Some(FilterValue::Int(v)) => assert_eq!(*v, 7, "取值应来自 auth.tenant_id"),
        other => panic!("租户作用域取值应为 Int(7)，实际 {other:?}"),
    }
}

#[test]
fn 租户豁免作用域_超管豁免不产生条件() {
    let scopes = AuthScopes::tenant_unless_super("tenant_id");
    assert!(
        scopes.to_filters(&super_admin_auth()).is_empty(),
        "SuperAdmin 跨租户全量，不得产生任何租户条件（ADR-066 决策 1）"
    );
}

#[test]
fn 资源组合器_作用域由资源单点承载() {
    let scoped = Resource::scoped(AuthScopes::tenant("tenant_id").and_user("user_id"));
    assert_eq!(
        scoped.scopes().to_filters(&auth()).len(),
        2,
        "带作用域资源应完整承载两条声明"
    );

    let unscoped = Resource::unscoped();
    assert!(unscoped.scopes().is_empty(), "无作用域资源不得隐式附带任何声明");

    // 默认构造等价于 unscoped：不存在「忘了声明就自动带上租户隔离」的隐式行为
    assert!(Resource::default().scopes().is_empty());
}
