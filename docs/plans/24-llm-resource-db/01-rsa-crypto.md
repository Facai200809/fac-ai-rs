# 步骤 1：RSA-OAEP 非对称加密（shared/auth）

> 文件：`src/shared/auth/mod.rs` + `Cargo.toml`
> 依赖：无（复用现有 `base64`；新增 `rsa` crate）

---

## 目标

在共享层 `shared/auth` 新增 RSA-OAEP 非对称加密能力：gateway 用**公钥**加密 api-key 后写库，agent/worker 用**私钥**解密后调用大模型。`shared/auth` 是叶子模块，同时暴露加密与解密函数，进程按角色只加载自己所需的那把密钥（ADR-033 决策 2）。

---

## 模块结构

```
src/shared/auth/
├── mod.rs        ← 追加 RSA 加密/解密函数（与既有 argon2/AES 共存）
Cargo.toml        ← 新增 rsa 依赖
```

---

## 核心定义

```rust
/// RSA-OAEP 公钥加密（gateway 写侧用：加密 api-key 落库）
///
/// `public_key_pem` 为 PEM 格式的 RSA 公钥；返回 base64 密文。
pub fn rsa_encrypt_public(plain: &str, public_key_pem: &str) -> anyhow::Result<String> { ... }

/// RSA-OAEP 私钥解密（agent/worker 读侧用：解密 api-key）
///
/// `private_key_pem` 为 PEM 格式的 RSA 私钥；返回解密后的明文。
pub fn rsa_decrypt_private(encoded: &str, private_key_pem: &str) -> anyhow::Result<String> { ... }
```

---

## 调用关系

```
gateway(写侧, 仅公钥) ── rsa_encrypt_public ──▶ (llm_providers.api_key_ciphertext) 落库
agent/worker(读侧, 仅私钥) ── rsa_decrypt_private ◀── 读库密文 ── 解密后调用大模型
```

---

## 设计要点

1. **算法选型 OAEP not PKCS1v15**：RSA-OAEP（SHA-256）带随机填充，防止相同明文固定密文带来的选择明文攻击，契合密钥入库场景。
2. **一个叶子模块同时放加密/解密**：`shared/auth` 是叶子、无 IO，不违反依赖方向；「gateway 不能读」「agent 不能写」由**进程加载哪把密钥**在装配期保证，而非在共享层做静态拆分——密钥分置是运行时职责（见步骤 2/6 的 `[llm]` 配置加载）。
3. **PEM 输入**：公私钥以 PEM 字符串写入配置文件，避免二进制/hex 的脆弱编码；用 `rsa::pkcs8` / `pkcs1` 特征解析标准 PEM。
4. **密文 base64 编码**：与既有 AES 工具保持一致的输出形态，DB 列存 base64 文本。
5. **新增依赖**：`rsa = "0.9"`（RustCrypto 系，维护活跃，轻量）；是否符合「复用优先」——纯标准库无此能力，属合理新增。

**验收**：`rsa_encrypt_public` / `rsa_decrypt_private` 往返解密一致；加密同明文两次结果不同；错误密钥/非法 PEM 返回 `Err`。单测覆盖。