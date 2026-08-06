//! `gateway::middleware::jwt` 模块测试——JWT 签发/验签链路纯逻辑。
//!
//! 聚焦验签核心：Claims 序列化往返、token 签发与验签、伪造/过期 token 拒绝。
//! 不构造 AppState（其 `db` 字段需活体连接），直接用 jsonwebtoken 对 Claims 往返验证，
//! 覆盖 `jwt_auth` 验签路径同款逻辑（`issue_token` 的 exp 计算属时钟逻辑，不在此断言）。

use crate::gateway::middleware::jwt::Claims;
use crate::shared::schema::system::UserRole;

use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use std::time::{SystemTime, UNIX_EPOCH};

/// 测试签名密钥
const TEST_SECRET: &[u8] = b"test-secret-key";

/// 构造 Claims（exp 相对当前时间的偏移秒数，正数=未来，负数=已过期）
fn claims(user_id: i64, exp_offset_secs: i64) -> Claims {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("系统时间应在 1970 之后")
        .as_secs() as i64;
    Claims {
        user_id,
        tenant_id: 1,
        username: "alice".into(),
        role: UserRole::User,
        exp: (now + exp_offset_secs) as usize,
    }
}

#[test]
fn jwt_签发与验签往返_字段一致() {
    let c = claims(42, 3600);
    let token = encode(
        &Header::default(),
        &c,
        &EncodingKey::from_secret(TEST_SECRET),
    )
    .expect("签发失败");

    let data = decode::<Claims>(
        &token,
        &DecodingKey::from_secret(TEST_SECRET),
        &Validation::default(),
    )
    .expect("合法 token 验签应通过");

    assert_eq!(data.claims.user_id, 42);
    assert_eq!(data.claims.tenant_id, 1);
    assert_eq!(data.claims.username, "alice");
    assert_eq!(data.claims.role, UserRole::User);
}

#[test]
fn jwt_伪造token_验签失败() {
    let c = claims(1, 3600);
    // 用攻击者密钥签发 → 原密钥验签必须失败
    let forged = encode(
        &Header::default(),
        &c,
        &EncodingKey::from_secret(b"attacker-key"),
    )
    .expect("伪造签发失败");

    let res = decode::<Claims>(
        &forged,
        &DecodingKey::from_secret(TEST_SECRET),
        &Validation::default(),
    );
    assert!(res.is_err(), "伪造 token 应验签失败");
}

#[test]
fn jwt_篡改token_验签失败() {
    let c = claims(1, 3600);
    let token = encode(
        &Header::default(),
        &c,
        &EncodingKey::from_secret(TEST_SECRET),
    )
    .expect("签发失败");

    // 破坏签名段 → 验签必须失败
    let mut parts: Vec<&str> = token.split('.').collect();
    assert_eq!(parts.len(), 3);
    parts[2] = "AAAA";
    let tampered = parts.join(".");

    let res = decode::<Claims>(
        &tampered,
        &DecodingKey::from_secret(TEST_SECRET),
        &Validation::default(),
    );
    assert!(res.is_err(), "签名被篡改应验签失败");
}

#[test]
fn jwt_过期token_验签失败() {
    let c = claims(1, -3600); // exp 已过期 1 小时
    let token = encode(
        &Header::default(),
        &c,
        &EncodingKey::from_secret(TEST_SECRET),
    )
    .expect("签发失败");

    let res = decode::<Claims>(
        &token,
        &DecodingKey::from_secret(TEST_SECRET),
        &Validation::default(),
    );
    assert!(res.is_err(), "过期 token 应验签失败");
}
