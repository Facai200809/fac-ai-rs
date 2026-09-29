//! 租户 key 工具与可用性判定单元测试（ADR-057 决策 1 / 14 / 15，plan 057-058 步骤 05）。
//!
//! 覆盖 `gateway::key` 的全部纯函数 + `tenant_key_auth` 里抽出的可用性判定
//! （`key_is_usable`）。中间件本体（查库 / 注入 `AuthUser`）需活体 DB，
//! 由 `src/test/integration/open_channel_smoke.rs` 覆盖。
//!
//! 覆盖点：
//! - `generate()`：形态（前缀 / 长度 / 大小写）、`secret_hash` 一致、两次生成不重复
//! - `hash_secret()`：定长 64 hex、确定性、标准测试向量
//! - `constant_time_eq()`：相等 / 等长不等 / 长度不等
//! - `parse_tenant_key()`：合法形态 + 五种非法形态
//! - `KeyStatus`：DB 字符串往返 + 未知值 fail-closed
//! - `key_is_usable()`：active / disabled / 未知 / 未过期 / 边界 / 已过期

use crate::gateway::key;
use crate::gateway::middleware::tenant_key::key_is_usable;
use crate::shared::schema::system::KeyStatus;

/// 判断字符串是否为「指定前缀 + 全小写 hex」形态。
fn is_prefixed_lower_hex(s: &str, prefix: &str, hex_len: usize) -> bool {
    let Some(rest) = s.strip_prefix(prefix) else {
        return false;
    };
    rest.len() == hex_len
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

// ────────────────────────────────────────────────────────────────────
// generate / new_app_id：形态与随机性
// ────────────────────────────────────────────────────────────────────

#[test]
fn generate_产物形态符合决策14() {
    let g = key::generate().expect("生成 key 失败");

    assert!(
        is_prefixed_lower_hex(&g.key_id, "fk_", 16),
        "key_id 应为 fk_ + 16 位小写 hex，实际 {}",
        g.key_id
    );
    assert!(
        is_prefixed_lower_hex(&g.app_id, "app_", 16),
        "app_id 应为 app_ + 16 位小写 hex，实际 {}",
        g.app_id
    );
    assert_eq!(
        g.secret.len(),
        64,
        "secret 为 32 字节 hex = 64 字符（决策 14 要求 ≥32 字节熵）"
    );
    assert!(
        g.secret.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "secret 应为小写 hex"
    );
}

#[test]
fn generate_secret_hash与secret一致() {
    let g = key::generate().expect("生成 key 失败");
    assert_eq!(
        g.secret_hash,
        key::hash_secret(&g.secret),
        "落库的 secret_hash 必须等于 sha256(secret)"
    );
    assert_ne!(g.secret_hash, g.secret, "落库的不能是明文");
}

#[test]
fn generate_两次生成互不相同() {
    let a = key::generate().expect("生成 key 失败");
    let b = key::generate().expect("生成 key 失败");
    for (name, x, y) in [
        ("key_id", &a.key_id, &b.key_id),
        ("secret", &a.secret, &b.secret),
        ("app_id", &a.app_id, &b.app_id),
    ] {
        assert_ne!(x, y, "两次生成的 {name} 不应相同（禁止可推导构造）");
    }
}

#[test]
fn new_app_id_不含分段符以适配影子用户名三段结构() {
    // `identity::shadow_username` 以 `__` 分段 ext__{tenant_id}__{app_id}__{external_user_id}，
    // app_id 若含 `__` 会让三段结构解析歧义（生成形态为 `app_` + hex，天然只含单个 `_`）
    for _ in 0..32 {
        let app_id = key::new_app_id().expect("生成 app_id 失败");
        assert!(!app_id.contains("__"), "app_id 不得含分段符 `__`：{app_id}");
        assert!(
            app_id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
            "app_id 字符集限定 [a-z0-9_]：{app_id}"
        );
    }
}

// ────────────────────────────────────────────────────────────────────
// hash_secret
// ────────────────────────────────────────────────────────────────────

#[test]
fn hash_secret_定长64位小写hex() {
    for input in ["", "a", "a-longer-secret-value", &"x".repeat(4096)] {
        let h = key::hash_secret(input);
        assert_eq!(h.len(), 64, "SHA-256 hex 恒 64 字符（决策 15 的定长前提）");
        assert!(
            h.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "应为小写 hex"
        );
    }
}

#[test]
fn hash_secret_确定性且对输入敏感() {
    assert_eq!(key::hash_secret("abc"), key::hash_secret("abc"));
    assert_ne!(key::hash_secret("abc"), key::hash_secret("abd"));
    assert_ne!(key::hash_secret("abc"), key::hash_secret("abc "));
}

#[test]
fn hash_secret_标准测试向量() {
    // NIST 空串向量，确认用的确实是 SHA-256 而非别的摘要
    assert_eq!(
        key::hash_secret(""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        key::hash_secret("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

// ────────────────────────────────────────────────────────────────────
// constant_time_eq
// ────────────────────────────────────────────────────────────────────

#[test]
fn 常量时间比较_相等为真() {
    assert!(key::constant_time_eq("", ""));
    assert!(key::constant_time_eq("abc", "abc"));
    assert!(key::constant_time_eq(
        &key::hash_secret("s"),
        &key::hash_secret("s")
    ));
}

#[test]
fn 常量时间比较_等长不等为假() {
    assert!(!key::constant_time_eq("abc", "abd"));
    // 仅最后一位不同也要判否（覆盖 XOR 累加的末位）
    assert!(!key::constant_time_eq("aaaa", "aaab"));
    assert!(!key::constant_time_eq("aaaa", "baaa"));
}

#[test]
fn 常量时间比较_长度不等为假() {
    // 长度本身不是秘密（hex 哈希恒 64 字符），故提前返回 false 不构成有效侧信道
    assert!(!key::constant_time_eq("abc", "abcd"));
    assert!(!key::constant_time_eq("", "a"));
}

#[test]
fn 常量时间比较_非ASCII不panic() {
    assert!(key::constant_time_eq("键", "键"));
    assert!(!key::constant_time_eq("键", "值"));
}

// ────────────────────────────────────────────────────────────────────
// parse_tenant_key
// ────────────────────────────────────────────────────────────────────

#[test]
fn 解析请求头_合法形态() {
    assert_eq!(
        key::parse_tenant_key("fk_0123456789abcdef.deadbeef"),
        Some(("fk_0123456789abcdef", "deadbeef"))
    );
}

#[test]
fn 解析请求头_无分隔符返回None() {
    assert_eq!(key::parse_tenant_key("fk_0123456789abcdef"), None);
    assert_eq!(key::parse_tenant_key(""), None);
}

#[test]
fn 解析请求头_任一段为空返回None() {
    assert_eq!(key::parse_tenant_key(".deadbeef"), None);
    assert_eq!(key::parse_tenant_key("fk_abc."), None);
    assert_eq!(key::parse_tenant_key("."), None);
}

#[test]
fn 解析请求头_三段及以上返回None() {
    // 设计要点 4：收紧到恰 2 段，避免「secret 含 `.` 时脱敏/长度校验」出现边界歧义
    assert_eq!(key::parse_tenant_key("fk_abc.dead.beef"), None);
    assert_eq!(key::parse_tenant_key("a.b.c.d"), None);
}

#[test]
fn 解析请求头_onlyFirst分隔符生效但不接受剩余点() {
    // `split_once` 只切第一个点，剩余部分含点即拒绝
    assert_eq!(key::parse_tenant_key("k.s."), None);
    assert_eq!(key::parse_tenant_key("k..s"), None);
}

// ────────────────────────────────────────────────────────────────────
// KeyStatus：DB 字符串往返 + fail-closed
// ────────────────────────────────────────────────────────────────────

#[test]
fn key_status_db字符串往返() {
    for s in [KeyStatus::Active, KeyStatus::Disabled] {
        assert_eq!(KeyStatus::from_db_str(s.to_db_str()), s);
    }
    assert_eq!(KeyStatus::Active.to_db_str(), "active");
    assert_eq!(KeyStatus::Disabled.to_db_str(), "disabled");
}

#[test]
fn key_status_未知值回退为disabled_fail_closed() {
    // 认证链路上的未知值必须往「拒绝」一侧倒（与 UserRole / UserKind 策略一致）
    for unknown in ["", "ACTIVE", "Active", "enabled", "revoked", "1", "null"] {
        assert_eq!(
            KeyStatus::from_db_str(unknown),
            KeyStatus::Disabled,
            "未知状态「{unknown}」应回退为 Disabled"
        );
    }
}

#[test]
fn key_status_display为db字符串() {
    assert_eq!(KeyStatus::Active.to_string(), "active");
    assert_eq!(KeyStatus::Disabled.to_string(), "disabled");
}

// ────────────────────────────────────────────────────────────────────
// key_is_usable：状态 + 过期
// ────────────────────────────────────────────────────────────────────

#[test]
fn 可用性_active且不过期_可用() {
    assert!(key_is_usable("active", None, 1_000));
    assert!(key_is_usable("active", Some(2_000), 1_000));
}

#[test]
fn 可用性_禁用态不可用() {
    assert!(!key_is_usable("disabled", None, 1_000));
    assert!(!key_is_usable("disabled", Some(2_000), 1_000));
}

#[test]
fn 可用性_未知状态不可用() {
    // fail-closed：DB 被手工写坏时不允许放行
    assert!(!key_is_usable("", None, 1_000));
    assert!(!key_is_usable("ACTIVE", None, 1_000));
}

#[test]
fn 可用性_已过期不可用() {
    assert!(!key_is_usable("active", Some(999), 1_000));
}

#[test]
fn 可用性_过期时刻边界仍可用() {
    // `exp` 是「最后一毫秒仍有效」；`now > exp` 才判过期
    assert!(key_is_usable("active", Some(1_000), 1_000));
    assert!(!key_is_usable("active", Some(1_000), 1_001));
}

#[test]
fn 可用性_过期时间为None视为永不过期() {
    assert!(key_is_usable("active", None, i64::MAX));
}
