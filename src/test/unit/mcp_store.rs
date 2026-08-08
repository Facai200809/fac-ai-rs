//! MCP store + 密钥加解密单元测试（ADR-009）。
//!
//! 纯逻辑测试（无 DB）：密钥 AES-256-GCM 加密/解密往返 + 边界条件。
//! DB CRUD 需活体数据库，标记 #[ignore] 或放入 test/tmp/。

use crate::agent::external::mcp::store;

// ── 密钥加解密（纯逻辑，无 DB）────────────────────────────────

#[test]
fn 密钥加解密_往返一致() {
    // 生成一个 32 字节的 hex 密钥
    let key_hex = "a".repeat(64); // 32 bytes = 64 hex chars
    let plain = "my-secret-api-key-12345";

    let encrypted = store::encrypt_secret(plain, &key_hex).unwrap();
    // 加密结果不等于明文
    assert_ne!(encrypted, plain);
    // 加密结果是 base64
    assert!(encrypted.len() > 12);

    let decrypted = store::decrypt_secret(&encrypted, &key_hex).unwrap();
    assert_eq!(decrypted, plain);
}

#[test]
fn 密钥加解密_相同明文每次密文不同() {
    let key_hex = "b".repeat(64);
    let plain = "test-secret";

    let enc1 = store::encrypt_secret(plain, &key_hex).unwrap();
    let enc2 = store::encrypt_secret(plain, &key_hex).unwrap();
    // nonce 随机 → 密文不同
    assert_ne!(enc1, enc2);

    // 但都能解密回同一明文
    assert_eq!(
        store::decrypt_secret(&enc1, &key_hex).unwrap(),
        plain
    );
    assert_eq!(
        store::decrypt_secret(&enc2, &key_hex).unwrap(),
        plain
    );
}

#[test]
fn 密钥加解密_错误密钥解密失败() {
    let key1 = "c".repeat(64);
    let key2 = "d".repeat(64);
    let plain = "secret-value";

    let encrypted = store::encrypt_secret(plain, &key1).unwrap();
    let result = store::decrypt_secret(&encrypted, &key2);
    assert!(result.is_err(), "用错误密钥解密应该失败");
}

#[test]
fn 密钥加解密_密钥长度校验() {
    let short_key = "ab"; // 只有 1 字节
    let result = store::encrypt_secret("test", short_key);
    assert!(result.is_err(), "短密钥应该报错");
}

#[test]
fn 密钥加解密_非hex密钥报错() {
    let invalid_key = "xyz".repeat(21) + "x"; // 非法 hex 字符
    let result = store::encrypt_secret("test", &invalid_key);
    assert!(result.is_err(), "非 hex 密钥应该报错");
}
