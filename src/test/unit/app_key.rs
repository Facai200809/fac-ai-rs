//! `/app-key` 管理面纯逻辑单元测试（ADR-057 决策 13 / 14 / 16，plan 057-058 步骤 06）。
//!
//! 覆盖两块无需 DB 的逻辑：
//! 1. **租户归属判定**（`resolve_target_tenant`）：决策 13 的两层权限中 handler 那层。
//!    路径层（`ADMIN_PATHS`）只回答「谁能进接口」，本函数回答「能对哪些租户操作」——
//!    单靠路径层无法表达「租户管理员限本租户」。
//! 2. **DTO 不泄露 secret**（设计要点 9）：`AppKey` 与 `AppKeyCreated` 的类型分离是契约，
//!    本文件用序列化结果把它钉死——杜绝「某天在列表里顺手 clone 一下 secret」。
//!
//! `ensure_app_id_reusable`（复用 `app_id` 需本租户已签发过）需活体 DB，
//! 由 `src/test/integration/open_channel_smoke.rs` 覆盖。

use serde_json::Value;

use crate::gateway::error::ApiError;
use crate::gateway::handler::business::app_key::resolve_target_tenant;
use crate::gateway::middleware::jwt::AuthUser;
use crate::shared::models::system::tenant_key;
use crate::shared::schema::system::{AppKey, AppKeyCreated, KeyStatus, UserRole};

/// 构造指定角色与租户的认证身份。
fn auth(role: UserRole, tenant_id: i64) -> AuthUser {
    AuthUser {
        user_id: 7001,
        tenant_id,
        username: "tester".into(),
        role,
    }
}

/// 断言结果是 `ApiError::Forbidden`（越权 MUST 被拒绝，且不以「资源不存在」掩盖）。
fn assert_forbidden(res: Result<i64, ApiError>) {
    match res {
        Err(ApiError::Forbidden(_)) => {}
        other => panic!("应返回 Forbidden，实际：{other:?}"),
    }
}

// ────────────────────────────────────────────────────────────────────
// resolve_target_tenant：决策 13 的 handler 层
// ────────────────────────────────────────────────────────────────────

#[test]
fn 租户管理员_省略tenant_id时归属本租户() {
    let res = resolve_target_tenant(&auth(UserRole::TenantAdmin, 100), None);
    assert_eq!(res.expect("应放行"), 100);
}

#[test]
fn 租户管理员_指定本租户放行() {
    let res = resolve_target_tenant(&auth(UserRole::TenantAdmin, 100), Some(100));
    assert_eq!(res.expect("应放行"), 100);
}

#[test]
fn 租户管理员_指定他人租户拒绝() {
    // 决策 13 的核心：租户管理员只能自助开通本租户
    assert_forbidden(resolve_target_tenant(&auth(UserRole::TenantAdmin, 100), Some(200)));
}

#[test]
fn 超级管理员_省略tenant_id时归属本租户() {
    let res = resolve_target_tenant(&auth(UserRole::SuperAdmin, 1), None);
    assert_eq!(res.expect("应放行"), 1);
}

#[test]
fn 超级管理员_可指定任意租户() {
    for target in [0_i64, 1, 100, 999_999, i64::MAX] {
        let res = resolve_target_tenant(&auth(UserRole::SuperAdmin, 1), Some(target));
        assert_eq!(res.expect("超管可为任意租户签发"), target);
    }
}

#[test]
fn 普通用户_一律拒绝() {
    // `role_auth` 已在路径层挡住；这里是第二层防御（白名单被误改后不至于静默放行）
    assert_forbidden(resolve_target_tenant(&auth(UserRole::User, 100), None));
    assert_forbidden(resolve_target_tenant(&auth(UserRole::User, 100), Some(100)));
    assert_forbidden(resolve_target_tenant(&auth(UserRole::User, 100), Some(200)));
}

// ────────────────────────────────────────────────────────────────────
// DTO 不泄露 secret（设计要点 9）
// ────────────────────────────────────────────────────────────────────

/// 构造一行 key 记录。
fn model() -> tenant_key::Model {
    tenant_key::Model {
        id: 555,
        tenant_id: 100,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_001,
        deleted_at: None,
        key_id: "fk_0123456789abcdef".into(),
        secret_hash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
        app_id: "app_0123456789abcdef".into(),
        status: "active".into(),
        expires_at: Some(1_800_000_000_000),
        name: Some("轮换用".into()),
    }
}

#[test]
fn appkey序列化_不含secret与secret_hash() {
    let dto = AppKey::from(model());
    let json = serde_json::to_value(&dto).expect("序列化应成功");
    let text = json.to_string();

    // 关键词检索：字段名与值两路都不允许出现
    assert!(
        !text.contains("secret"),
        "AppKey 序列化结果不得含 secret（设计要点 9）：{text}"
    );
    assert!(
        !text.contains("e3b0c442"),
        "AppKey 不得携带 secret_hash 的值：{text}"
    );

    let obj = json.as_object().expect("应为对象");
    assert_eq!(
        obj.len(),
        9,
        "AppKey 字段清单固定（id/tenant_id/key_id/app_id/status/name/expires_at/created_at/updated_at）：{text}"
    );
}

#[test]
fn appkey映射_字段与状态取值正确() {
    let dto = AppKey::from(model());
    assert_eq!(dto.id.0, 555);
    assert_eq!(dto.tenant_id.0, 100);
    assert_eq!(dto.key_id, "fk_0123456789abcdef");
    assert_eq!(dto.app_id, "app_0123456789abcdef");
    assert_eq!(dto.status, KeyStatus::Active);
    assert_eq!(dto.status.to_db_str(), "active");
    assert_eq!(dto.expires_at, Some(1_800_000_000_000));
    assert_eq!(dto.created_at, 1_700_000_000_000);
    assert_eq!(dto.updated_at, 1_700_000_000_001);
}

#[test]
fn appkey映射_未知状态回退为disabled() {
    let mut m = model();
    m.status = "手工写坏的值".into();
    assert_eq!(AppKey::from(m).status, KeyStatus::Disabled);
}

#[test]
fn appkeycreated序列化_含明文secret_即唯一一次() {
    // 正向对照：只有 AppKeyCreated 携带 secret（决策 14），
    // 与上一条断言构成「谁有谁没有」的成对约束
    let dto = AppKeyCreated {
        id: 555.into(),
        tenant_id: 100.into(),
        key_id: "fk_0123456789abcdef".into(),
        secret: "cafebabe".repeat(8),
        app_id: "app_0123456789abcdef".into(),
        status: KeyStatus::Active,
        name: None,
        expires_at: None,
        created_at: 1_700_000_000_000,
    };
    let json = serde_json::to_value(&dto).expect("序列化应成功");
    assert_eq!(
        json.get("secret").and_then(Value::as_str),
        Some("cafebabe".repeat(8).as_str()),
        "AppKeyCreated 是 secret 的唯一出现位置"
    );
    assert!(
        json.get("secret_hash").is_none(),
        "哈希值永远不下发（落库即止）"
    );
}
