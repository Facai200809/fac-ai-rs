//! RSA-OAEP 非对称加密单元测试（plan 24 步骤 1，src/shared/auth/mod.rs）。
//!
//! 覆盖：公钥加密 → 私钥解密往返一致；同明文两次加密不同（OAEP 随机填充）；
//! 非法 PEM / 错误密钥解密的错误路径；密文非 base64 的错误路径。

use rsa::pkcs8::EncodePrivateKey;
use rsa::pkcs8::{EncodePublicKey, LineEnding};
use rsa::rand_core::OsRng;
use rsa::{RsaPrivateKey, RsaPublicKey};

use crate::shared::auth::{rsa_decrypt_private, rsa_encrypt_public};

/// 生成 2048 位 RSA 密钥对，返回 (公钥 PEM, 私钥 PEM)
fn generate_keypair() -> (String, String) {
    let private = RsaPrivateKey::new(&mut OsRng, 2048).expect("2048 位 RSA 私钥生成失败");
    let public = RsaPublicKey::from(&private);
    let pub_pem = public
        .to_public_key_pem(LineEnding::LF)
        .expect("公钥转 PEM 失败");
    let priv_pem = private
        .to_pkcs8_pem(LineEnding::LF)
        .expect("私钥转 PEM 失败")
        .to_string();
    (pub_pem, priv_pem)
}

#[test]
fn 公钥加密_私钥解密_往返一致() {
    let (pub_pem, priv_pem) = generate_keypair();
    let secret = "sk-abcdef1234567890";
    let cipher = rsa_encrypt_public(secret, &pub_pem).expect("公钥加密失败");
    // 密文应非明文本身
    assert_ne!(cipher, secret, "密文不应等于明文");
    let plain = rsa_decrypt_private(&cipher, &priv_pem).expect("私钥解密失败");
    assert_eq!(plain, secret, "往返解密应与原文一致");
}

#[test]
fn 同明文_两次加密_密文不同() {
    let (pub_pem, _priv_pem) = generate_keypair();
    let secret = "sk-constant";
    let c1 = rsa_encrypt_public(secret, &pub_pem).expect("第一次加密失败");
    let c2 = rsa_encrypt_public(secret, &pub_pem).expect("第二次加密失败");
    assert_ne!(c1, c2, "OAEP 随机填充应使同明文两次密文不同");
}

#[test]
fn 非法公钥PEM_加密失败() {
    let err = rsa_encrypt_public("sk-x", "not-a-pem").unwrap_err();
    assert!(err.to_string().contains("RSA 公钥解析失败"), "应报公钥解析失败，实际：{err}");
}

#[test]
fn 非法私钥PEM_解密失败() {
    let err = rsa_decrypt_private("AAAA", "not-a-pem").unwrap_err();
    assert!(err.to_string().contains("RSA 私钥解析失败"), "应报私钥解析失败，实际：{err}");
}

#[test]
fn 非base64密文_解密失败() {
    let (pub_pem, priv_pem) = generate_keypair();
    let cipher = rsa_encrypt_public("sk-x", &pub_pem).expect("加密失败");
    // 篡改密文为非法 base64
    let bad = format!("{cipher}!!!");
    let err = rsa_decrypt_private(&bad, &priv_pem).unwrap_err();
    assert!(err.to_string().contains("base64 解码失败"), "应报 base64 解码失败，实际：{err}");
}

#[test]
fn 用错误私钥_解密失败() {
    let (pub_pem, _priv_pem_ok) = generate_keypair();
    let (_other_pub, other_priv_pem) = generate_keypair();
    let cipher = rsa_encrypt_public("sk-x", &pub_pem).expect("加密失败");
    let err = rsa_decrypt_private(&cipher, &other_priv_pem).unwrap_err();
    assert!(err.to_string().contains("RSA 解密失败"), "错误私钥应解密失败，实际：{err}");
}