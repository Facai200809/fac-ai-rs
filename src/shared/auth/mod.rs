//! 密码哈希工具。
//!
//! 基于 argon2（OWASP 推荐算法），封装密码哈希与校验。
//! 仅依赖 argon2 crate，不引用其他内部模块，可被 gateway / worker / cli 复用。
//!
//! 存储格式为 argon2 的 PHC 字符串（`$argon2id$...`），自描述参数，
//! 校验时直接解析哈希串，无需额外保存盐值。

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::password_hash::{
    rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
};
use argon2::Argon2;
use base64::{engine::general_purpose, Engine as _};

/// 对明文密码进行 argon2 哈希，返回 PHC 格式字符串。
///
/// 每次调用生成随机盐，相同密码每次哈希结果不同。
pub fn hash_password(password: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("argon2 哈希失败: {e}"))?;
    Ok(hash.to_string())
}

/// 校验明文密码是否与 PHC 哈希串匹配。
///
/// 返回 `Ok(true)` 表示匹配，`Ok(false)` 表示不匹配，
/// 哈希串格式非法返回 `Err`。
pub fn verify_password(password: &str, phc_hash: &str) -> anyhow::Result<bool> {
    let parsed = PasswordHash::new(phc_hash)
        .map_err(|e| anyhow::anyhow!("密码哈希格式错误: {e}"))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

// ── AES-256-GCM 加密辅助 ─────────────────────────────────────

/// 从 hex 编码主密钥初始化 AES-256-GCM 密码器
///
/// `key_hex` 为 hex 编码的 32 字节（256 位）主密钥。
fn init_cipher(key_hex: &str) -> anyhow::Result<Aes256Gcm> {
    let key_bytes = hex::decode(key_hex)
        .map_err(|e| anyhow::anyhow!("密钥 hex 解码失败：{e}"))?;
    if key_bytes.len() != 32 {
        anyhow::bail!("AES-256 主密钥必须为 32 字节（当前 {} 字节）", key_bytes.len());
    }
    Aes256Gcm::new_from_slice(&key_bytes)
        .map_err(|e| anyhow::anyhow!("AES 密钥初始化失败：{e}"))
}

/// AES-256-GCM 加密
///
/// 输出格式：base64(nonce || ciphertext)，nonce 为 12 字节随机值。
/// `key_hex` 为 hex 编码的 32 字节（256 位）主密钥。
pub fn encrypt_secret(plain: &str, key_hex: &str) -> anyhow::Result<String> {
    let cipher = init_cipher(key_hex)?;

    // 生成随机 nonce（12 字节）
    let mut nonce_bytes = [0u8; 12];
    use std::io::Read;
    // 从 /dev/urandom 读取（跨平台兼容，不依赖 rand crate）
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut nonce_bytes))
        .map_err(|e| anyhow::anyhow!("nonce 生成失败：{e}"))?;

    let nonce = Nonce::from(nonce_bytes);
    let ciphertext = cipher
        .encrypt(&nonce, plain.as_bytes())
        .map_err(|e| anyhow::anyhow!("AES 加密失败：{e}"))?;

    // nonce || ciphertext → base64
    let mut combined = Vec::with_capacity(12 + ciphertext.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&ciphertext);
    Ok(general_purpose::STANDARD.encode(&combined))
}

/// AES-256-GCM 解密
///
/// 输入格式：base64(nonce || ciphertext)
pub fn decrypt_secret(encoded: &str, key_hex: &str) -> anyhow::Result<String> {
    let cipher = init_cipher(key_hex)?;

    let combined = general_purpose::STANDARD
        .decode(encoded)
        .map_err(|e| anyhow::anyhow!("base64 解码失败：{e}"))?;
    if combined.len() < 13 {
        anyhow::bail!("密文过短（至少 13 字节：12 nonce + 1 ciphertext）");
    }
    let (nonce_bytes, ciphertext) = combined.split_at(12);
    let mut nonce_arr = [0u8; 12];
    nonce_arr.copy_from_slice(nonce_bytes);
    let nonce = Nonce::from(nonce_arr);
    let plaintext = cipher
        .decrypt(&nonce, ciphertext)
        .map_err(|e| anyhow::anyhow!("AES 解密失败：{e}"))?;

    String::from_utf8(plaintext).map_err(|e| anyhow::anyhow!("解密结果非 UTF-8：{e}"))
}
