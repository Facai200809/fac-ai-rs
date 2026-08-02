//! 密码哈希工具。
//!
//! 基于 argon2（OWASP 推荐算法），封装密码哈希与校验。
//! 仅依赖 argon2 crate，不引用其他内部模块，可被 gateway / worker / cli 复用。
//!
//! 存储格式为 argon2 的 PHC 字符串（`$argon2id$...`），自描述参数，
//! 校验时直接解析哈希串，无需额外保存盐值。

use argon2::password_hash::{
    rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
};
use argon2::Argon2;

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
