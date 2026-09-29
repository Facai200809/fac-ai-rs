# 步骤 05：租户 key 表与鉴权中间件

> 文件：`src/shared/models/system.rs`、`src/shared/schema/system.rs`、`src/gateway/key.rs`（新增）、`src/gateway/middleware/tenant_key.rs`（新增）、`src/gateway/middleware/mod.rs`、`src/gateway/mod.rs`、`src/migration/m20260928_000002_tenant_keys.rs`（新增）、`src/migration/mod.rs`
> 依赖：[步骤 01](./01-identity-schema.md)、[步骤 02](./02-shadow-account.md)、[步骤 04](./04-config-role-profile.md)

---

## 目标

建第二条认证通道：`X-Tenant-Key: <key_id>.<secret>` 头 → 校验租户 key → 解析外部用户身份（步骤 02 的开户）→ 注入 `AuthUser`，使**业务层零改动**地获得一个已认证用户（ADR-057 决策 1 / 14 / 15）。

---

## 模块结构

```
src/gateway/
├── key.rs                       ← 新增：key 材料生成 / 哈希 / 常量时间比较 / 请求头解析
├── middleware/
│   ├── mod.rs                   ← ＋pub mod tenant_key;
│   └── tenant_key.rs            ← 新增：tenant_key_auth 中间件
└── mod.rs                       ← AppState ＋external_auto_provision

src/shared/
├── models/system.rs             ← ＋tenant_key entity（sys_tenant_keys）
└── schema/system.rs             ← ＋KeyStatus 枚举、AppKey DTO

src/migration/
├── m20260928_000002_tenant_keys.rs   ← 新增
└── mod.rs                             ← 注册

src/test/unit/
├── tenant_key.rs                ← 新增：key 生成 / 解析 / 哈希比较 / 状态与过期判定
└── mod.rs                       ← 登记
```

---

## 核心定义

### 1. `KeyStatus` 枚举（`src/shared/schema/system.rs`）

```rust
/// 租户 key 状态（ADR-057 决策 2：可独立启用 / 禁用 / 轮换）。
///
/// 与 [`UserKind`] 同构：DB 存 `snake_case` 字符串，未知值回退为 `Disabled`
/// ——**兜底更严**（未知状态视为不可用，而非放行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyStatus { Active, Disabled }

impl KeyStatus {
    pub fn from_db_str(s: &str) -> Self { ... }
    pub fn to_db_str(self) -> &'static str { ... }
}
```

### 2. `tenant_key` entity（`src/shared/models/system.rs`）

```rust
pub mod tenant_key {
    // 租户 key 表（ADR-057 决策 2）：一把 key 标识 (tenant_id, app_id)
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("sys_tenant_keys", {
        /// key 标识：明文、可索引、随 secret 一次性下发（决策 14）
        key_id: String,
        /// secret 的 SHA-256 十六进制哈希；明文**不落库、不落日志**（决策 14 / 15）
        secret_hash: String,
        /// 外部应用标识（FacAI 生成，决策 16）——同租户下**可多把 key 复用同一 app_id**（轮换）
        app_id: String,
        /// 状态：`active` | `disabled`
        status: String,
        /// 过期时间（毫秒时间戳；NULL = 不过期）
        expires_at: Option<i64>,
        /// 备注名（管理端区分同一 app 下的多把 key；可空）
        name: Option<String>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}
```

> **不设 `last_used_at`**：key 校验在**每请求**热路径上，一次 UPDATE 即写放大。可观测性由访问日志（含 `app_id` / `external_user_id`，ADR-057 正面后果）承担。

### 3. `gateway/key.rs`（新增）

```rust
//! 租户 key 的材料生成与校验工具（ADR-057 决策 1 / 14 / 15 / 16）。
//!
//! 领域专属（`<key_id>.<secret>` 组合格式、`app_*` 命名空间），只有 gateway 消费，
//! 故不放 `shared/auth`（叶子模块保持通用凭据语义：密码哈希 / 对称与非对称加解密）。
//! 随机数取 `/dev/urandom`（对齐 `shared/auth` 既有做法，不引入 rand 依赖）。

/// 租户 key 请求头（ADR-057 决策 1：**不复用 `Authorization`**，避免同一头两种语义）
pub const TENANT_KEY_HEADER: &str = "X-Tenant-Key";

/// 外部平台声明的用户标识头（必填）
pub const EXTERNAL_USER_ID_HEADER: &str = "X-External-User-Id";

/// 外部用户展示名头（可选）
pub const EXTERNAL_USER_NAME_HEADER: &str = "X-External-User-Name";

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
/// 熵来源：`/dev/urandom`（32 字节 = 256 位，决策 14 要求 ≥32 字节熵）。
/// **禁止**任何可推导构造（自增 ID / 时间戳 / `app_id` 派生）。
pub fn generate() -> anyhow::Result<GeneratedKey> { ... }

/// 生成 `app_id`（`app_` + 16 位小写 hex）。
///
/// 字符集限定 `[a-z0-9_]` 且不含分段符 `__`——它要进影子用户名
/// `ext__{tenant_id}__{app_id}__{external_user_id}` 的三段结构（步骤 02 设计要点 4）。
pub fn new_app_id() -> String { ... }

/// 计算 secret 的 SHA-256 hex 哈希（决策 15：热路径用快速哈希，不用 argon2）。
pub fn hash_secret(secret: &str) -> String { ... }

/// 常量时间字符串比较（决策 15）。
///
/// 长度不等直接返回 `false`（长度本身不是秘密）；等长时逐字节 XOR 累加后统一判定。
/// 不引入 `subtle` 依赖——5 行实现即达同等语义。
pub fn constant_time_eq(a: &str, b: &str) -> bool { ... }

/// 解析 `X-Tenant-Key` 头值 → `(key_id, secret)`。
///
/// 返回 `None`：无 `.` 分隔符 / 任一段为空 / 段数不为 2。
pub fn parse_tenant_key(raw: &str) -> Option<(&str, &str)> { ... }
```

### 4. `tenant_key_auth` 中间件（`src/gateway/middleware/tenant_key.rs`）

```rust
//! 租户 key 认证中间件（ADR-057 决策 1 / 3）。
//!
//! 与 [`jwt_auth`](super::jwt::jwt_auth) **并列的第二条通道**：独立请求头、
//! 独立 Router 层（决策 3），不落进既有的全局 `jwt_auth` 层。
//!
//! 本中间件是「外部身份 → AuthUser」的**唯一转换点**：下游 handler 只看到一份普通
//! `AuthUser`，与 JWT 通道产出的完全同构——这是 ADR-058「业务层零改动」的落地点。

/// 开放通道认证中间件（axum `from_fn_with_state` 风格）。
///
/// ```text
/// 1. 取 X-Tenant-Key        → 缺失 / 非 UTF-8 / 结构非法 → 401
/// 2. 查 sys_tenant_keys     → 未命中 → 401（不区分「key 不存在」与「已禁用」）
/// 3. 状态与过期              → status != active 或已过期 → 401
/// 4. sha256(secret) 比对     → 不等 → 401（常量时间）
/// 5. 取 X-External-User-Id  → 缺失 / 规范化失败 → 401
/// 6. 取 X-External-User-Name（可选，作 display_name）
/// 7. identity::resolve_or_create(db, key.tenant_id, key.app_id, ...,
///                                state.external_auto_provision)
///                           → Err(Unauthorized) 若开户关闭且未开户
/// 8. 注入 AuthUser { user_id, tenant_id, username, role: User }
/// ```
///
/// **所有失败一律 401，且文案为空**（不返回 body）：开放面是公网面，
/// 任何差异化的错误信息都是给扫描者的信号。key 不存在 / 被禁用 / 过期 / secret 错误
/// **MUST NOT** 在状态码或响应体上可区分。
pub async fn tenant_key_auth(
    State(state): State<AppState>,
    mut req: Request<axum::body::Body>,
    next: Next,
) -> Result<Response, StatusCode> { ... }
```

### 5. `AppState` 增字段（`src/gateway/mod.rs`）

```rust
pub struct AppState {
    // ... 既有字段（jwt_secret 已在步骤 04 改为 Option）
    /// 外部身份自动开户开关（来自配置 `[open] external-auto-provision`，ADR-058 决策 7）。
    ///
    /// 只有 open 进程为配置值；其余进程恒 `false`——它们不承载开放通道，
    /// 该字段永不被读（`tenant_key_auth` 也不挂）。
    pub external_auto_provision: bool,
}
```

### 6. 迁移 `m20260928_000002_tenant_keys.rs`

`up()`：建 `sys_tenant_keys` 表 + 2 条索引。

| 列 | 类型 | 说明 |
|---|---|---|
| `id` | `BIGINT NOT NULL PRIMARY KEY` | 雪花 ID |
| `tenant_id` | `BIGINT NOT NULL` | 归属租户 |
| `key_id` | `VARCHAR(64) NOT NULL` | key 标识（明文） |
| `secret_hash` | `VARCHAR(64) NOT NULL` | SHA-256 hex（64 字符定长） |
| `app_id` | `VARCHAR(64) NOT NULL` | 外部应用标识 |
| `status` | `VARCHAR(16) NOT NULL DEFAULT 'active'` | 状态 |
| `expires_at` | `BIGINT NULL` | 过期时间（毫秒） |
| `name` | `VARCHAR(128) NULL` | 备注名 |
| `created_at` / `updated_at` | `BIGINT NOT NULL` | 毫秒时间戳 |
| `deleted_at` | `BIGINT NULL` | 软删标记 |

索引：

| 名称 | 列 | 类型 |
|---|---|---|
| `uk_tenant_keys_key_id` | `(key_id)` | 部分唯一，`WHERE deleted_at IS NULL`（原生 SQL，对齐 `uk_agent_skills_tenant_name` 写法） |
| `idx_tenant_keys_tenant_id` | `(tenant_id)` | 普通（管理端列表维度） |

---

## 调用关系

```
开放请求（公网）
  │  X-Tenant-Key: fk_a1b2...<.>9f8e...          ← 独立请求头（决策 1）
  │  X-External-User-Id: user_42
  │  X-External-User-Name: 张三                    （可选）
  ▼
build_open_router（步骤 07）
  │  .layer(from_fn_with_state(state, tenant_key_auth))
  ▼
tenant_key_auth
  ├─◀ state.db           查 sys_tenant_keys（uk_tenant_keys_key_id）
  ├─◀ key::hash_secret / constant_time_eq
  ├─▶ identity::resolve_or_create  ──▶ 影子 user_id（步骤 02）
  └─ 注入 AuthUser ──▶ 下游 handler（与 JWT 通道产出的 AuthUser 完全同构）
                          │
                          └─▶ ADR-059 的 Resource scope（tenant_id + user_id）自动生效
                              —— 无需任何外部用户专用分支
```

---

## 设计要点

1. **所有认证失败一律 401、无响应体、不可区分**：开放面在公网。若「key 不存在」返回 401 而「secret 错误」返回 403、或「已过期」带专门文案，攻击者可据此判断 `key_id` 是否有效，把随机猜 `key_id` 变成可枚举。`key_id` 本身不是秘密（明文落库、可索引），但它**是否已签发**是。
2. **`secret_hash` 定长 `VARCHAR(64)`**：SHA-256 hex 恒 64 字符。定长让「哈希算法被悄悄换掉」这件事在 DDL 层可见（换算法必然改长度）。
3. **不建 `last_used_at`**（README 关键决策 6）：每请求 UPDATE 会把认证热路径的一次索引查询变成「查询 + 写 + WAL」，且 `sys_tenant_keys` 会成为高频写表。ADR-057 正面后果已把调用侧可观测性交给访问日志。
4. **载荷格式用 `.` 分隔且仅允许 2 段**：`parse_tenant_key` 段数必须恰为 2。若允许 3 段以上（`split_once` 后 secret 里再含 `.`），secret 的熵不受影响，但会让「secret 含 `.` 时长度校验/日志脱敏」出现边界。收紧到 2 段，多余段一律拒绝。
5. **常量时间比较拒绝长度不等（非定长比较）**：比较的是**哈希值**而非原 secret——攻击者即使通过时序拿到「哈希匹配前缀长度」也无法反推 secret（哈希单向）。故这里用「长度先比（长度是公开信息，hex 恒 64）+ 等长逐字节 XOR」即可，无需填充对齐。
6. **`AppState` 带 `external_auto_provision` 而不是中间件直接读 `AppConfig`**：中间件签名受 `from_fn_with_state` 约束，只能拿到 `AppState`；且 AppState 本就是「进程级不可变配置的运行时快照」（`gateway/mod.rs` 既有注释）。**不新增第二份配置来源**是这条约束的意义。
7. **`status` 与 `expires_at` 都在中间件内判定，不下推到 SQL**：把 `status = 'active'` 放进 WHERE 会让「key 不存在」与「key 被禁用」在 SQL 层就合并——这看似更高效，但会让「禁用后仍要能查出这把 key 用于审计」的路径消失（管理端列表需要看到禁用态）。故查询只按 `key_id` + 软删过滤，状态语义在 Rust 层判定。
8. **`role` 恒为 `UserRole::User`（硬编码，不读库）**：ADR-058 决策 3 规定外部身份恒 `role = user`；ADR-057 负面后果 3 强调「一旦影子账号获得 admin 角色，就会命中 `/media` 的管理员豁免分支，可跨用户读取本租户全部产物」。既然影子行是自动创建的，角色就不该有「从库里读出来」的路径——**硬编码是安全约束的表达，不是偷懒**。若将来需要外部管理员，那是新决策。
9. **`expires_at` 用毫秒时间戳**：对齐 `database-contract.md` §2「时间戳字段一律 UTC 毫秒级 i64」，也让它天然满足 ADR-015 的「时间戳不转 string」。
10. **`name` 字段虽非 ADR 显式要求，仍加**：决策 2 明确「可多把并存」，而轮换期新旧两把并存是常态；没有备注名，管理端只能看到两串随机 `key_id`，无法判断哪把即将废弃。这是 ADR 未覆盖但运维必需的最小补充。

---

## 验收

```bash
cargo run -- migration
cargo test --lib tenant_key
```

- [ ] `X-Tenant-Key` 缺失 / 无 `.` / 三段 → 401
- [ ] `key_id` 不存在 / 已禁用 / 已过期 / secret 错误 → 均返回 401，且**响应体为空、状态码一致**
- [ ] 合法 key + 合法 `X-External-User-Id` → 放行，下游 handler 收到正确的 `AuthUser`（`tenant_id` 来自 key，`user_id` 来自影子行）
- [ ] `external_auto_provision = false` 且标识未开户 → 401，且**未新建任何 `sys_users` / `ext_user_identities` 行**
- [ ] 同一 key 两次请求（首次开户 / 二次命中）产出**同一个 `user_id`**
- [ ] `secret` 明文不出现在任何日志输出中（人工核对 tracing 语句）
- [ ] `uk_tenant_keys_key_id` 唯一约束生效：同 `key_id` 二次插入失败
- [ ] 同租户下同 `app_id` 可插入多把 key（轮换前提，无唯一约束阻挡）
