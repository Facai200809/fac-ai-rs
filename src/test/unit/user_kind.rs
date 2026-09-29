//! `UserKind` 枚举单元测试（ADR-058 决策 2，plan 057-058 步骤 01）。
//!
//! 聚焦纯逻辑（不依赖活体资源）：
//! - `from_db_str`：数据库字符串 → 枚举（含未知值回退）
//! - `to_db_str`：枚举 → 数据库存储字符串
//! - `Display` trait 实现
//! - serde 序列化 / 反序列化（snake_case）

use crate::shared::schema::system::{UserKind, UserRole};

// ── from_db_str ──

#[test]
fn from_db_str_平台用户() {
    assert_eq!(UserKind::from_db_str("platform"), UserKind::Platform);
}

#[test]
fn from_db_str_外部身份() {
    assert_eq!(UserKind::from_db_str("external"), UserKind::External);
}

#[test]
fn from_db_str_未知值回退为平台用户() {
    // 回退策略「默认更严」：外部身份是少数派，兜底成平台用户不会意外放大权限
    assert_eq!(UserKind::from_db_str("unknown"), UserKind::Platform);
    assert_eq!(UserKind::from_db_str(""), UserKind::Platform);
}

#[test]
fn from_db_str_大小写敏感() {
    // DB 值域受控（只能由本枚举写入），大写不视为合法值
    assert_eq!(UserKind::from_db_str("EXTERNAL"), UserKind::Platform);
}

// ── to_db_str ──

#[test]
fn to_db_str_两种来源映射正确() {
    assert_eq!(UserKind::Platform.to_db_str(), "platform");
    assert_eq!(UserKind::External.to_db_str(), "external");
}

#[test]
fn from_db_str与to_db_str_双向一致() {
    for original in [UserKind::Platform, UserKind::External] {
        let db_str = original.to_db_str();
        let parsed = UserKind::from_db_str(db_str);
        assert_eq!(original, parsed, "双向转换不一致: {db_str}");
    }
}

// ── Display ──

#[test]
fn display_输出与to_db_str一致() {
    for kind in [UserKind::Platform, UserKind::External] {
        assert_eq!(kind.to_string(), kind.to_db_str());
    }
}

// ── serde ──

#[test]
fn serde_序列化为snake_case() {
    assert_eq!(
        serde_json::to_string(&UserKind::Platform).unwrap(),
        r#""platform""#
    );
    assert_eq!(
        serde_json::to_string(&UserKind::External).unwrap(),
        r#""external""#
    );
}

#[test]
fn serde_反序列化snake_case() {
    let kind: UserKind = serde_json::from_str(r#""platform""#).unwrap();
    assert_eq!(kind, UserKind::Platform);

    let kind: UserKind = serde_json::from_str(r#""external""#).unwrap();
    assert_eq!(kind, UserKind::External);
}

// ── 与 UserRole 正交 ──

#[test]
fn kind与role_各自独立解析() {
    // 外部身份恒为 role = user，但两个维度互不干扰：任一侧取值不影响另一侧
    let kind = UserKind::from_db_str("external");
    let role = UserRole::from_db_str("super_admin");
    assert_eq!(kind, UserKind::External);
    assert_eq!(role, UserRole::SuperAdmin);
    // 值域不重叠：`kind` 字符串不会被 `UserRole` 解析成非默认值，反之亦然
    assert_eq!(UserKind::from_db_str("super_admin"), UserKind::Platform);
    assert_eq!(UserRole::from_db_str("external"), UserRole::User);
}
