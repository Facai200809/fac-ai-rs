//! 外部身份与影子账号开户单元测试（ADR-058，plan 057-058 步骤 02）。
//!
//! 聚焦纯逻辑（不依赖活体 DB）：
//! - `shadow_username`：三段命名空间构造、隔离性、长度上界
//! - `normalize_external_user_id` / `normalize_app_id`：字符集与长度边界
//! - 哨兵密码值「不可校验」这一顺序约束前提
//!
//! `resolve_or_create` 的幂等开户需活体 DB，覆盖在
//! `src/test/integration/external_identity.rs`。

use crate::gateway::identity::{
    ExternalIdentity, SHADOW_PASSWORD_SENTINEL, SHADOW_USERNAME_PREFIX, SHADOW_USERNAME_SEP,
    normalize_app_id, normalize_external_user_id, shadow_username,
};
use crate::shared::auth::verify_password;

// ── 影子用户名构造 ──

#[test]
fn 影子用户名_三段结构可肉眼解析() {
    let name = shadow_username(9001, "app_0123456789abcdef", "user-42");
    assert_eq!(name, "ext__9001__app_0123456789abcdef__user-42");
    assert!(name.starts_with(SHADOW_USERNAME_PREFIX));
}

#[test]
fn 影子用户名_以双下划线分段故外部标识可含点() {
    // ADR-058 决策 8 修订：分隔符由 `.` 改为 `__`，正是为了让含 `.` 的外部标识得以接入
    // （原实现以 `.` 分段，必须禁止 `.` 进入标识，导致 `order.v2` 这类标识无法开户）
    let name = shadow_username(1, "app_a", "order.v2");
    assert_eq!(name, "ext__1__app_a__order.v2");
    assert_eq!(
        name.split(SHADOW_USERNAME_SEP).collect::<Vec<_>>(),
        vec!["ext", "1", "app_a", "order.v2"],
        "按 `__` 拆分应恰好还原三段——`.` 不参与分段"
    );
}

#[test]
fn 影子用户名_分段上限落在映射表定长列内() {
    // 各段取上限：雪花 tenant_id 19 位 + app_id 24 + external_user_id 200
    let tenant = i64::MAX; // 19 位
    let app_id = "a".repeat(24);
    let ext = "x".repeat(200);
    let name = shadow_username(tenant, &app_id, &ext);
    assert_eq!(
        name.len(),
        252,
        "三段拼接上界应恰为 3 (ext) + 2 (__) + 19 + 2 + 24 + 2 + 200"
    );

    // 注意：`sys_users.username` 是**无长度上限**的 varchar（`m20260801_000001_initial.rs`
    // 用 `.string()`，PG 不写长度即无界），所以 252 不是它的列宽约束。
    // 真正的定长约束在映射表：`ext_user_identities.external_user_id` VARCHAR(256)、
    // `app_id` VARCHAR(64)（`m20260928_000001`）——分段上限必须落在其内。
    assert!(
        ext.len() <= 256,
        "external_user_id 不得超 ext_user_identities.external_user_id（VARCHAR(256)）：{}",
        ext.len()
    );
    assert!(
        app_id.len() <= 64,
        "app_id 不得超 ext_user_identities.app_id（VARCHAR(64)）：{}",
        app_id.len()
    );
}

#[test]
fn 影子用户名_租户与应用构成隔离维度() {
    let base = shadow_username(1, "app_a", "ext-1");
    assert_ne!(base, shadow_username(2, "app_a", "ext-1"), "不同租户应不同名");
    assert_ne!(base, shadow_username(1, "app_b", "ext-1"), "不同应用应不同名");
    assert_ne!(base, shadow_username(1, "app_a", "ext-2"), "不同外部标识应不同名");
}

// ── 外部身份结构（公开面契约） ──

#[test]
fn 外部身份_公开面字段承载影子账号坐标() {
    // `ExternalIdentity` 是阶段 2 中间件构造 `AuthUser` 的唯一来源：`tenant_id` / `user_id`
    // 直接决定归属与隔离口径，`username` 必须与 `shadow_username` 同源，不得另行拼接
    let identity = ExternalIdentity {
        user_id: 42,
        tenant_id: 9001,
        username: shadow_username(9001, "app_0123456789abcdef", "ext-user-001"),
        display_name: Some("张三".into()),
    };
    assert_eq!(
        identity.username,
        "ext__9001__app_0123456789abcdef__ext-user-001"
    );
    assert_eq!(identity.display_name.as_deref(), Some("张三"));
    assert!(
        identity
            .username
            .contains(&format!("__{}__", identity.tenant_id)),
        "用户名中的租户段必须与 tenant_id 字段同源，否则会串租户"
    );
}

// ── 外部用户标识规范化 ──

#[test]
fn 规范化_合法标识原样保留() {
    assert_eq!(
        normalize_external_user_id("u-123_abc").as_deref(),
        Some("u-123_abc")
    );
    assert_eq!(normalize_external_user_id("12345").as_deref(), Some("12345"));
    assert_eq!(
        normalize_external_user_id("aBcDeF").as_deref(),
        Some("aBcDeF"),
        "大小写必须原样保留——改写会让同一用户的两次调用落到两个影子账号"
    );
}

#[test]
fn 规范化_前后空白被trim而内部空白被拒() {
    assert_eq!(normalize_external_user_id("  u1  ").as_deref(), Some("u1"));
    assert_eq!(normalize_external_user_id("u 1"), None);
}

#[test]
fn 规范化_空串与全空白被拒() {
    assert_eq!(normalize_external_user_id(""), None);
    assert_eq!(normalize_external_user_id("   "), None);
}

#[test]
fn 规范化_含双下划线被拒而单下划线与点放行() {
    // `__` 是影子用户名的分段符（ADR-058 决策 8），禁用它保证 `ext__{t}__{a}__{e}` 可逆。
    // 单个 `_` 与 `.` 都不是分段符：前者是常见标识字符，后者是本决策特意放行的形态。
    assert_eq!(normalize_external_user_id("a__b"), None);
    assert_eq!(normalize_external_user_id("__"), None);
    assert_eq!(normalize_external_user_id("a_b").as_deref(), Some("a_b"));
    assert_eq!(
        normalize_external_user_id("order.v2").as_deref(),
        Some("order.v2"),
        "`.` 必须放行——原 `禁 .` 规则已随分隔符改用 `__` 而撤销"
    );
}

#[test]
fn 规范化_超长被拒而边界值通过() {
    let at_limit = "x".repeat(200);
    let over_limit = "x".repeat(201);
    assert_eq!(normalize_external_user_id(&at_limit).as_deref(), Some(at_limit.as_str()));
    assert_eq!(normalize_external_user_id(&over_limit), None);
}

#[test]
fn 规范化_非可见ASCII被拒() {
    assert_eq!(normalize_external_user_id("用户1"), None, "非 ASCII");
    assert_eq!(normalize_external_user_id("u\u{7}1"), None, "控制字符");
    assert_eq!(normalize_external_user_id("u\u{0}"), None, "NUL");
}

// ── 应用标识规范化 ──

#[test]
fn 应用标识_接收FacAI生成形态() {
    assert_eq!(
        normalize_app_id("app_0123456789abcdef").as_deref(),
        Some("app_0123456789abcdef")
    );
}

#[test]
fn 应用标识_拒绝非法字符() {
    assert_eq!(normalize_app_id("app.x"), None, "含点");
    assert_eq!(normalize_app_id("app__x"), None, "含分段符 `__`");
    assert_eq!(normalize_app_id("App_x"), None, "含大写");
    assert_eq!(normalize_app_id("app x"), None, "含空白");
    assert_eq!(normalize_app_id(""), None, "空串");
}

#[test]
fn 应用标识_超长被拒() {
    let over_limit = "a".repeat(25);
    assert_eq!(normalize_app_id(&over_limit), None);
    assert!(normalize_app_id(&"a".repeat(24)).is_some());
}

// ── 哨兵密码值与登录顺序约束 ──

#[test]
fn 哨兵密码值_不是合法PHC故校验报错() {
    // 这是「登录路径必须按 kind 提前拒绝」的前提：哨兵值让 verify_password 返回 Err
    // （而非 Ok(false)），经 `?` 会变成 500，故判定必须早于密码校验（ADR-058 决策 6）
    assert!(
        verify_password("任意密码", SHADOW_PASSWORD_SENTINEL).is_err(),
        "哨兵值必须不可校验，否则「影子账号无法登录」的可测性失去基础"
    );
    assert!(verify_password(SHADOW_PASSWORD_SENTINEL, SHADOW_PASSWORD_SENTINEL).is_err());
}
