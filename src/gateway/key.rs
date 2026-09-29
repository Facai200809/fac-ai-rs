//! 租户 key 的材料生成与校验工具（ADR-057 决策 1 / 14 / 15 / 16）。
//!
//! 领域专属（`<key_id>.<secret>` 组合格式、`fk_` / `app_` 命名空间），只有 gateway 消费，
//! 故不放 `shared/auth`（叶子模块保持通用凭据语义：密码哈希 / 对称与非对称加解密）。
//! 随机数取 `/dev/urandom`（对齐 `shared/auth` 既有做法，不引入 rand 依赖）。
//!
//! ## 明文 secret 的出现范围（决策 14 / 15）
//!
//! `secret` 明文**只在两个瞬间存在**：`generate()` 的返回值、以及签发响应的响应体。
//! 此后 DB 里只有 `sha256(secret)`（[`hash_secret`]），日志里一个字段都不许有。
//! 本模块不提供任何 `secret → 明文` 的反向能力——这是「只存哈希」在代码层面的保证。

use sha2::{Digest, Sha256};

/// 租户 key 请求头（ADR-057 决策 1：**不复用 `Authorization`**，避免同一头两种语义）。
///
/// 头名**固定不可配**：契约稳定性优先于配置灵活性——可配会让「文档说的头」
/// 与「实现接受的头」漂移，而漂移只会在集成方联调时被发现。
pub const TENANT_KEY_HEADER: &str = "X-Tenant-Key";

/// 外部平台声明的用户标识头（必填）。
pub const EXTERNAL_USER_ID_HEADER: &str = "X-External-User-Id";

/// 外部用户展示名头（可选）。
pub const EXTERNAL_USER_NAME_HEADER: &str = "X-External-User-Name";

/// `key_id` 前缀（明文落库、可索引、便于运维一眼识别形态）。
const KEY_ID_PREFIX: &str = "fk_";

/// `app_id` 前缀（FacAI 生成，决策 16）。
const APP_ID_PREFIX: &str = "app_";

/// 标识类字段的 hex 长度（16 个 hex 字符 = 8 字节 = 64 位随机）。
const IDENT_HEX_LEN: usize = 16;

/// secret 的熵字节数（32 字节 = 256 位，决策 14 要求 ≥32 字节熵）。
const SECRET_BYTES: usize = 32;

/// key 生成产物。**`secret` 是唯一一次出现明文的地方**（决策 14）。
pub struct GeneratedKey {
    /// `fk_` + 16 位小写 hex（明文落库，可索引）
    pub key_id: String,
    /// 32 字节 CSPRNG 的 hex 编码（64 字符）——仅随创建响应返回一次，此后不可找回
    pub secret: String,
    /// `sha256(secret)` 的 hex 编码（落库）
    pub secret_hash: String,
    /// `app_` + 16 位小写 hex（决策 16：由 FacAI 生成）
    pub app_id: String,
}

/// 生成一把新 key（新 `app_id`）。
///
/// 熵来源：`/dev/urandom`（32 字节 = 256 位）。
/// **禁止**任何可推导构造（自增 ID / 时间戳 / `app_id` 派生）——可推导的 secret
/// 等于没有 secret。
pub fn generate() -> anyhow::Result<GeneratedKey> {
    let key_id = format!("{KEY_ID_PREFIX}{}", hex::encode(random_bytes(IDENT_HEX_LEN / 2)?));
    let app_id = new_app_id()?;
    let secret = hex::encode(random_bytes(SECRET_BYTES)?);
    let secret_hash = hash_secret(&secret);
    Ok(GeneratedKey {
        key_id,
        secret,
        secret_hash,
        app_id,
    })
}

/// 生成 `app_id`（`app_` + 16 位小写 hex）。
///
/// 字符集限定 `[a-z0-9_]`；生成形态为「`app_` + 纯 hex」，天然只含**单个** `_`、不含分段符 `__`
/// ——它要进影子用户名 `ext__{tenant_id}__{app_id}__{external_user_id}` 的三段结构
/// （`identity::shadow_username`，ADR-058 决策 8：以 `__` 分段）。
///
/// 返回 `Result` 而非裸 `String`：熵源读取失败时必须能被上层感知，
/// 用 panic 兜底会让「随机数不可用」变成进程崩溃而非可处理的错误。
pub fn new_app_id() -> anyhow::Result<String> {
    Ok(format!("{APP_ID_PREFIX}{}", hex::encode(random_bytes(IDENT_HEX_LEN / 2)?)))
}

/// 计算 secret 的 SHA-256 hex 哈希（决策 15：热路径用快速哈希，不用 argon2）。
///
/// 为什么不用 argon2：key 校验在**每请求**热路径上，argon2 的刻意慢化是为「低熵口令」
/// 设计的，而这里的 secret 是 256 位 CSPRNG 输出，穷举不可行。用定长快哈希即可，
/// 且换取的是「每请求一次 SHA-256」的常数成本。
pub fn hash_secret(secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    hex::encode(hasher.finalize())
}

/// 常量时间字符串比较（决策 15）。
///
/// 长度不等直接返回 `false`（长度本身不是秘密）；等长时逐字节 XOR 累加后统一判定。
/// 不引入 `subtle` 依赖——几行实现即达同等语义。
///
/// 关于「拒绝长度不等」是否是侧信道：比较的是**哈希值**而非原 secret，
/// 攻击者即使通过时序拿到「哈希匹配前缀长度」也无法反推 secret（哈希单向），
/// 且 hex 哈希恒 64 字符，长度是公开信息。
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 解析 `X-Tenant-Key` 头值 → `(key_id, secret)`。
///
/// 返回 `None`：无 `.` 分隔符 / 任一段为空 / 段数不为 2。
///
/// 为什么收紧到恰 2 段：若允许 secret 内再含 `.`，secret 的熵不受影响，
/// 但会让「长度校验 / 日志脱敏 / 后续可能的扩展段」出现边界歧义。
pub fn parse_tenant_key(raw: &str) -> Option<(&str, &str)> {
    let (key_id, secret) = raw.split_once('.')?;
    if key_id.is_empty() || secret.is_empty() {
        return None;
    }
    if secret.contains('.') {
        return None;
    }
    Some((key_id, secret))
}

/// 从 CSPRNG 读取 `n` 字节。
///
/// 用 `/dev/urandom` 而非引入 `rand`：与 `shared/auth` 的 nonce 生成保持一致，
/// 且 Linux/macOS 上 `/dev/urandom` 即为内核 CSPRNG（无阻塞风险）。
fn random_bytes(n: usize) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;

    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|e| anyhow::anyhow!("CSPRNG 读取失败：{e}"))?;
    Ok(buf)
}
