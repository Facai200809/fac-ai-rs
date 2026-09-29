# 步骤 02：影子账号开户与登录拒绝

> 文件：`src/gateway/identity.rs`（新增）、`src/gateway/mod.rs`、`src/gateway/handler/business/auth.rs`、`src/gateway/handler/business/user.rs`
> 依赖：[步骤 01](./01-identity-schema.md)（`kind` 列 + 映射表已落地）

---

## 目标

实现「外部标识 → 影子账号」的**幂等开户**（ADR-058 决策 7），并把影子账号的**不可登录性**从「哈希恰好随机」升级为**显式规则**（决策 6），同时让管理端用户列表默认隐藏外部身份（决策 10）。

---

## 模块结构

```
src/gateway/
├── mod.rs                    ← ＋pub mod identity;（子模块登记）
├── identity.rs               ← 新增：影子账号开户（本步核心）
└── handler/business/
    ├── auth.rs               ← 登录 handler 增 kind 判定（决策 6）
    └── user.rs               ← /user/list 改自定义 handler（决策 10）

src/test/unit/
├── identity.rs               ← 新增：用户名构造 / 标识规范化 / 幂等开户（纯逻辑 + 内存断言）
└── mod.rs                    ← 登记
```

---

## 核心定义

### `src/gateway/identity.rs`

```rust
//! 外部身份解析与影子账号开户（ADR-058 决策 1 / 6 / 7 / 8）。
//!
//! ## 为什么在 gateway 而非 shared
//!
//! `shared/db/` 是泛型 CRUD，红线明确「db 不得依赖具体 models」（ARCHITECTURE.md §3.2-4）；
//! `shared/models/` 只描述结构不含查询逻辑（§3.2-3）。开户逻辑绑定具体 entity，且**只有
//! open 通道消费**（内部 JWT 通道的用户由管理面创建），故留在 `gateway/`。
//! 这不是「没来得及下沉」，而是依赖方向的必然结果。

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};

use crate::gateway::error::ApiError;
use crate::shared::db::operator;
use crate::shared::models::system::{ext_user_identity, user};
use crate::shared::schema::system::{UserKind, UserRole};

/// 影子账号的密码哈希哨兵值（ADR-058 决策 6）。
///
/// **不是合法的 argon2 PHC 字符串**，故 `auth::verify_password` 对其返回 `Err`（而非 `Ok(false)`）。
/// 这一点决定了登录路径的顺序约束：**必须在校验密码之前按 `kind` 拒绝**，
/// 否则会走到 `verify_password(...)?` 把 `Err` 转成 500，既泄露「该用户存在」也给出错误状态码。
pub(crate) const SHADOW_PASSWORD_SENTINEL: &str = "!external-no-login";

/// 影子账号用户名前缀（决策 8：全局唯一命名空间）
pub(crate) const SHADOW_USERNAME_PREFIX: &str = "ext";

/// 外部身份解析结果。
pub struct ExternalIdentity {
    /// 影子行 `sys_users.id`——同时是 `AuthUser.user_id`
    pub user_id: i64,
    pub tenant_id: i64,
    /// 影子用户名（`ext__{tenant_id}__{app_id}__{external_user_id}`）
    pub username: String,
    pub display_name: Option<String>,
}

/// 构造影子账号的用户名（ADR-058 决策 8）。
///
/// 形如 `ext__{tenant_id}__{app_id}__{external_user_id}`。`sys_users.username` 是**全局唯一**
/// （非 `(tenant_id, username)`），故三段拼成全局唯一命名空间；**不改动唯一约束**（决策 8）。
///
/// # Panics 边界
/// 不做长度截断——超长由调用方在 [`normalize_external_user_id`] 阶段拒绝（422/401），
/// 本函数假定入参已通过规范化。
pub fn shadow_username(tenant_id: i64, app_id: &str, external_user_id: &str) -> String { ... }

/// 规范化外部用户标识（ADR-058 负面后果 3 的残留风险收口）。
///
/// 返回 `None` 表示不可接受（调用方据此返回 401，不建号）：
/// - 空串 / 全空白
/// - 超长（> 200 字符）
/// - 含 `__`（影子用户名的分段符，含之则 `ext__{t}__{a}__{e}` 无法反推哪部分是标识）
/// - 含控制字符 / 非可见 ASCII 之外的字符集
///
/// 说明：`.` **不是**禁止字符——分段符改 `__` 正是为了放行含 `.` 的外部标识（ADR-058 决策 8）。
/// **只做字符集与长度约束，不做语义改写**（大小写、前后空格 trim 之外不改写）——
/// 外部标识的语义归外部平台，FacAI 改写了会导致「同一用户两次调用得到两个影子账号」。
pub fn normalize_external_user_id(raw: &str) -> Option<String> { ... }

/// 规范化外部应用标识——`app_id` 由 FacAI 生成（`app_` + 16 位小写 hex，见步骤 06），
/// 本函数仅做防御性校验（防手工写库注入非法值破坏影子用户名结构）。
pub fn normalize_app_id(raw: &str) -> Option<String> { ... }

/// 解析或开户（幂等，ADR-058 决策 7）。
///
/// # 流程
/// ```text
/// 1. SELECT ext_user_identities
///      WHERE tenant_id = ? AND app_id = ? AND external_user_id = ?
///        AND deleted_at IS NULL
///    命中 → 读 sys_users 影子行（校验 kind = external，不一致即 Internal 报错）
///           → 可选回填 display_name（仅当入参非空且与库中不同）
///           → 返回 ExternalIdentity
///
/// 2. 未命中：
///    a) auto_provision == false → Err(Unauthorized)     —— 应用级开关关闭（决策 7）
///    b) INSERT sys_users 影子行：
///         tenant_id      = 入参
///         username       = shadow_username(...)
///         password_hash  = SHADOW_PASSWORD_SENTINEL
///         role           = "user"                       —— 恒为普通用户（决策 3）
///         kind           = "external"
///         status         = "active"
///         display_name   = 入参
///       → 唯一约束冲突（username 撞名 / 并发）→ 回到步骤 1 重查一次
///         命中即返回；仍未命中 → Err(Internal)
///
///    c) INSERT ext_user_identities 映射行
///       → 唯一约束冲突（并发首调）→ 重查映射行，命中即返回此已建身份
///         仍未命中 → Err(Internal)
///
/// 3. 返回 ExternalIdentity
/// ```
///
/// # 为什么先建 `sys_users` 再建映射行，且失败时重查
/// ADR-058 决策 7 要求「并发首调以唯一索引 + 冲突重查保证只建一行」。
/// 映射表的唯一键冲突是**最终仲裁点**：两个并发请求可能各建一行影子 `sys_users`，
/// 但只有一个能插入映射行；另一个重查映射行即拿到胜者的 `user_id`。
/// 落败的那行影子账号成为**孤儿**（无映射引用），这是本方案接受的代价——
/// 概率极低（同一标识的首调并发），且能被数据库唯一索引保证「映射只一行」，
/// 而「映射只一行」才是归属正确性的前提。
pub async fn resolve_or_create(
    db: &DatabaseConnection,
    tenant_id: i64,
    app_id: &str,
    external_user_id: &str,
    display_name: Option<&str>,
    auto_provision: bool,
) -> Result<ExternalIdentity, ApiError> { ... }
```

### `auth.rs`：登录显式拒绝（决策 6）

`login_handler` 的改动位置（**必须在密码校验之前**）：

```rust
// 按用户名查询（含软删过滤）
let user_model = reader::one(/* ... */).await?
    .ok_or_else(|| ApiError::Unauthorized("用户名或密码错误".into()))?;

// 外部影子身份显式拒绝（ADR-058 决策 6）：不依赖「哈希恰好不可校验」这一隐式保证。
// 文案与「用户不存在 / 密码错误」完全一致，避免身份来源枚举。
// 位置必须在 verify_password 之前——哨兵值不是合法 PHC，verify_password 会返回 Err，
// 经 `?` 变成 500，既不安全也暴露「该用户存在」。
if UserKind::from_db_str(&user_model.kind) == UserKind::External {
    return Err(ApiError::Unauthorized("用户名或密码错误".into()));
}

// 校验密码（原逻辑不变）
```

### `user.rs`：管理端列表过滤（决策 10）

`GET /user/list` 由声明式 `Resource::list` 改为**自定义 `Endpoint` handler**：

```rust
/// 分页查询用户列表（管理端视图）。
///
/// **MUST** 过滤 `kind = platform`（ADR-058 决策 10）：外部影子身份若被列进管理端用户
/// 列表，会污染管理视图（决策 10 的正面意图），且管理员无从分辨哪些是真实平台账号。
/// 这是「记得做」的约束而非机制保证（ADR-058 负面后果 5），故在本 handler 就地强制。
async fn list_users_handler(
    state: AppState,
    req: Req<NoBody, UserListQuery>,
) -> Result<PaginatedResult<Vec<User>>, ApiError> {
    // 1. req.auth()?
    // 2. 组装 FilterItem：
    //      - 强制 kind = platform（查询参数无法覆盖）
    //      - 可选 group_id / status（保留原 filters 白名单）
    //      - deleted_at IS NULL
    // 3. reader::list(&state.db, ListQuery { ... }).await? → DTO 转换
    //    分页参数复用 shared::schema::common::Pagination（page / per_page 钳位语义不变）
}
```

- 查询参数类型 `UserListQuery`（`pub struct`，实现 `IntoParams`）承载 `page` / `per_page` / `group_id` / `status`，`Deserialize` 失败仍由框架返回 422。
- **`GET /user/{id}`（Detail）不改**：ADR-058 只要求列表默认隐藏，未要求按 ID 不可达（管理面仍需能查看影子行以排查问题）。
- **`POST /user/create` 显式置 `kind = platform`**：不依赖 DB 默认值，避免「将来某处漏设 kind 导致影子语义错位」的隐式路径。

---

## 调用关系

```
外部请求（阶段 2，步骤 05 的中间件）
  │  X-Tenant-Key: <key_id>.<secret>
  │  X-External-User-Id: <ext_id>
  ▼
tenant_key_auth ──验证 key──▶ (tenant_id, app_id)
  │
  └─▶ identity::resolve_or_create(db, tenant_id, app_id, ext_id, name, auto_provision)
        │
        ├─ 命中 ext_user_identities ────────────────┐
        │                                            ▼
        └─ 未命中 → INSERT sys_users(影子)      ExternalIdentity { user_id, ... }
                    → INSERT 映射行                    │
                                                       ▼
                                        AuthUser { user_id, tenant_id, username, role: User }
                                                       │
                                                       ▼
                                      既有 handler（归属校验 / View scope 全部零改动）

内部通道（不受本步影响）
  POST /auth/login ──▶ kind == External ? 401 : 正常签发 JWT
  GET  /user/list  ──▶ 强制 kind = platform
```

---

## 设计要点

1. **开户逻辑留在 `gateway/` 是依赖方向的必然，不是妥协**：`shared/db/` 不许绑具体 entity、`shared/models/` 不许含查询逻辑——两条都是 `ARCHITECTURE.md` §3.2 红线。若强行下沉需先改架构规则，收益为零（无第二个消费者）。
2. **哨兵值必须「不可校验」而非「很难破解」**：`!external-no-login` 根本不是 PHC 格式，`PasswordHash::new` 直接报错 → `verify_password` 返回 `Err`。这带来一个**必须记住的顺序约束**：登录路径的 `kind` 判定必须早于 `verify_password`。这条约束在代码注释与本文档各写一次，因为它是「显式拒绝」这一决策唯一的实现风险点。
3. **`normalize_external_user_id` 只做字符集与长度约束，不做语义改写**：ADR-058 负面后果 3 提到「外部标识含特殊字符需规范化」。规范化的正确边界是「保证影子用户名结构可逆」，而不是「猜测外部平台的标识语义」。改写大小写或折叠空白会让同一用户的两次调用落到两个影子账号——这比拒绝更糟。
4. **`__` 是硬禁止字符**：影子用户名用 `__` 做三段分隔（决策 8），外部标识里若有 `__`，`ext__1__app_x__a__b` 无法反推「哪部分是 external_user_id」。选禁止字符而非转义，是为了让影子用户名在运维排查时可肉眼解析。反之，`.` **不**受禁——它曾因「`.` 作分段符」而被禁，2026-09-29 分段符改 `__` 后 `.` 降为普通可见字符（含点标识此前无法接入，这是本次修订的直接动因）。
5. **并发开户允许产生孤儿影子行**：映射表唯一键是最终仲裁点（决策 7）。孤儿行无映射引用、无法登录、不出现在管理端列表（`kind = external` 被过滤），代价可接受；与之相对，若改用「先插映射再插用户」的顺序，则会出现**映射指向不存在的 user_id**——那是真正的悬空引用，更糟。
6. **登录拒绝同时覆盖「文案一致」与「状态码一致」**：与「用户不存在 / 密码错误」共用 `Unauthorized("用户名或密码错误")`。若改用 403 或不同文案，等于对外提供一个「该用户名是外部影子身份」的枚举接口。
7. **管理端列表过滤是 handler 级强制，不进 View 框架**：`View::List` 的 `filters` 是「允许透传的白名单字段」，语义上不该承载「恒定追加的隐藏条件」。为这一处需求给框架加 `always_filter` 能力，收益不抵框架复杂度（`coding-rule.md` §8「反对为了拆分/抽象而抽象」）。`/user/list` 本就是自定义 handler（create/update 已自定义），不引入新的不一致。
8. **`kind` 判定不写进 `jwt_auth`**：影子账号永远拿不到 JWT（登录被拒），`jwt_auth` 里加 `kind` 判定是死代码，且会让「JWT 通道」与「身份来源」产生不该有的耦合。

---

## 验收

```bash
cargo check
cargo test --lib identity            # 用户名构造 / 标识规范化 / 幂等开户
cargo test --lib -- integration::external_identity --ignored --nocapture
```

- [ ] 同名 `(tenant, app, ext_id)` 连续两次调用只建一行 `sys_users` 与一行映射
- [ ] 不同 `app_id` / 不同租户的同一 `ext_id` 建成不同影子账号（决策 5）
- [ ] `normalize_external_user_id` 对含 `__` / 空 / 超长输入返回 `None`（含 `.` 与单个 `_` 须放行）
- [ ] 用影子账号用户名 + 任意密码调 `POST /auth/login` → 401 且文案为「用户名或密码错误」
- [ ] 影子账号用户名 + 哨兵值调 `POST /auth/login` → **401 而非 500**（顺序约束生效）
- [ ] `GET /user/list` 不返回任何 `kind = external` 行；`GET /user/{id}` 仍可查到（按设计）
- [ ] `POST /user/create` 创建的行 `kind = platform`
