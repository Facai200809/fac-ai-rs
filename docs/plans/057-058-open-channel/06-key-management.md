# 步骤 06：租户 key 管理接口（`/app-key`）

> 文件：`src/gateway/handler/business/app_key.rs`（新增）、`src/gateway/handler/business/mod.rs`、`src/gateway/middleware/auth.rs`、`src/shared/schema/system.rs`
> 依赖：[步骤 05](./05-tenant-key-auth.md)

---

## 目标

在管理面提供租户 key 的签发与生命周期管理（ADR-057 决策 13 / 14 / 16）：租户管理员可自助签发本租户的 key，超管可为任意租户签发；明文 secret 仅在创建响应中出现一次，此后不可找回。

---

## 模块结构

```
src/gateway/
├── handler/business/
│   ├── mod.rs           ← ＋pub mod app_key;
│   └── app_key.rs       ← 新增：/app-key Namespace（create / list / enable / disable）
└── middleware/auth.rs   ← ADMIN_PATHS ＋"/app-key"

src/shared/schema/system.rs   ← ＋AppKey DTO / 创建请求 / 列表查询

src/test/unit/
├── app_key.rs           ← 新增：租户归属判定 / DTO 不泄露 secret / app_id 复用校验
└── mod.rs               ← 登记
```

---

## 核心定义

### 1. Namespace（`src/gateway/handler/business/app_key.rs`）

```rust
//! 租户 key 管理（ADR-057 决策 13 / 14 / 16）。
//!
//! 语义是**按租户签发**：`TenantAdmin` 仅可为自己租户签发，`SuperAdmin` 可为任意租户签发。
//! 该 Namespace **MUST 登记进 `ADMIN_PATHS`**（决策 13）——`role_auth` 是「默认放行」的
//! 白名单机制，未登记的路径对所有已登录用户放行，漏登记的后果不是「租户管理员用不了」，
//! 而是**任何登录用户都能给自己签发租户 key**。

pub fn group() -> Namespace<AppState> {
    let create  = Endpoint::new("/create", "POST", "签发租户 key（明文 secret 仅返回一次）", create_app_key_handler);
    let list    = /* 自定义 Endpoint（需按角色决定 tenant 过滤，白名单式过滤不放 View 层） */;
    let enable  = Endpoint::new("/{id}/enable",  "PUT", "启用租户 key", enable_app_key_handler);
    let disable = Endpoint::new("/{id}/disable", "PUT", "禁用租户 key", disable_app_key_handler);

    Namespace::new("app-key", "租户外部应用 key 管理", "/app-key")
        .endpoint(create).endpoint(list).endpoint(enable).endpoint(disable)
}
```

**端点清单**：

| 方法 | 路径 | 权限 | 说明 |
|---|---|---|---|
| POST | `/app-key/create` | 管理员（`ADMIN_PATHS`）+ handler 内租户判定 | 签发一把 key；响应**唯一一次**含明文 `secret` |
| GET | `/app-key/list` | 同上 | 分页列表，**不含** `secret` / `secret_hash` |
| PUT | `/app-key/{id}/enable` | 同上 | 启用 |
| PUT | `/app-key/{id}/disable` | 同上 | 禁用（泄露/废弃即时止损） |

> **不提供 `DELETE`**：ADR-057 决策 14 的处置路径是「新建一把（轮换）或禁用；**不提供原地重置**」。删除会让「曾签发过哪些 key」的审计链断裂。禁用是唯一的下线手段。
> **不提供 detail**：列表已返回全部非敏感字段，单独 detail 无额外信息。

### 2. DTO（`src/shared/schema/system.rs`）

```rust
/// 签发租户 key 请求。
///
/// - `tenant_id`：省略 = 当前租户（`TenantAdmin` 必须省略或等于自身租户）；
///   `SuperAdmin` 可显式指定实现跨租户签发
/// - `app_id`：省略 = 生成新的；提供 = **复用**本租户已被某把 key 使用过的 `app_id`（轮换路径）
/// - `expires_at`：毫秒时间戳，省略 = 不过期
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateAppKeyRequest {
    #[serde(default)]
    pub tenant_id: Option<SnowflakeId>,
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

/// 签发响应——**唯一一次**携带明文 secret（ADR-057 决策 14）。
#[derive(Debug, Serialize, ToSchema)]
pub struct AppKeyCreated {
    pub id: SnowflakeId,
    pub tenant_id: SnowflakeId,
    /// key 标识（明文，随响应下发）
    pub key_id: String,
    /// **明文 secret：仅本响应返回一次，此后不可找回**（决策 14）
    pub secret: String,
    pub app_id: String,
    pub status: KeyStatus,
    pub name: Option<String>,
    pub expires_at: Option<i64>,
    pub created_at: i64,
}

/// 列表 / 启用 / 禁用响应（**MUST NOT** 含 `secret` / `secret_hash`）。
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AppKey {
    pub id: SnowflakeId,
    pub tenant_id: SnowflakeId,
    pub key_id: String,
    pub app_id: String,
    pub status: KeyStatus,
    pub name: Option<String>,
    pub expires_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 列表查询参数。
#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct AppKeyListQuery {
    #[serde(default)] pub page: Option<u64>,
    #[serde(default)] pub per_page: Option<u64>,
    /// 按 app_id 过滤（同一 app 下的多把 key 归组查看）
    #[serde(default)] pub app_id: Option<String>,
    /// 按状态过滤（`active` / `disabled`）
    #[serde(default)] pub status: Option<String>,
}
```

### 3. handler 逻辑要点

```rust
/// 签发租户 key（ADR-057 决策 13 / 14 / 16）。
async fn create_app_key_handler(
    state: AppState, req: Req<CreateAppKeyRequest, NoQuery>,
) -> Result<AppKeyCreated, ApiError> {
    // 1. auth = req.auth()?；target_tenant = 解析请求的 tenant_id
    //      - 省略 → auth.tenant_id
    //      - 提供且 auth.role == TenantAdmin 且 != auth.tenant_id → 403（决策 13 越权 MUST 被拒绝）
    //      - 提供且 auth.role == SuperAdmin → 放行（可为任意租户签发）
    //    （role_auth 已在路径层挡住非管理员；此处是第二层：租户维度的越权）
    //
    // 2. app_id 解析：
    //      - 请求提供 → 校验本租户下存在使用该 app_id 的 key（`sys_tenant_keys`）
    //        不存在 → 422（防止手误造出与 ext_user_identities 不匹配的 app_id，造成身份断裂）
    //      - 省略 → key::new_app_id()
    //
    // 3. key::generate()/复用 app_id → 组装 ActiveModel：
    //      tenant_id = target_tenant, key_id, secret_hash, app_id, status = "active",
    //      expires_at, name
    //
    // 4. operator::insert → AppKeyCreated（含明文 secret）
    //
    // 5. 审计（ADR-057 负面后果 7）：tracing::info!(
    //      operator_user_id, operator_tenant_id, target_tenant_id, key_id, app_id, name, expires_at)
    //    —— **不含 secret**
}
```

`enable` / `disable`：按 `{id}` 查 key（软删过滤 + **租户归属校验**：`TenantAdmin` 只能操作本租户的 key，否则 404）→ 置 `status` → 返回 `AppKey`。

`list`：按角色决定租户过滤（`TenantAdmin` 强制 `tenant_id = auth.tenant_id`；`SuperAdmin` 不加租户条件，可选按 query 过滤）→ `reader::list` 分页 → DTO。

### 4. `ADMIN_PATHS` 登记（`src/gateway/middleware/auth.rs`）

```rust
pub(crate) const ADMIN_PATHS: &[&str] = &[
    "/user",
    "/group",
    "/access-log",
    "/agent-log",
    "/app-key",     // 租户 key 管理（ADR-057 决策 13：漏登记 = 任何登录用户可自签 key）
];
```

同时移除该文件顶部的 `// selfcheck:ignore-contract`（说明见下）。

---

## 调用关系

```
管理端（内部 JWT 通道）
  │  管理员 token
  ▼
jwt_auth → role_auth（ADMIN_PATHS 命中 /app-key）
  ▼
/app-key Namespace
  ├─ POST /create   ──▶ key::generate / hash_secret ──▶ sys_tenant_keys
  │                     └─▶ 响应含明文 secret（唯一一次）
  ├─ GET  /list     ──▶ sys_tenant_keys（按角色过滤租户）──▶ AppKey[]（无 secret）
  ├─ PUT  /{id}/enable
  └─ PUT  /{id}/disable
                          │
                          └─ 与开放通道的关系：key 只在 /app-key 签发，
                             tenant_key_auth（步骤 05）只读不写
```

---

## 设计要点

1. **路径必须叫 `/app-key` 而不是 `/tenant-key`（本计划与 ADR 的唯一有意偏差）**：`ADMIN_PATHS` / `SUPER_ADMIN_PATHS` 都是**前缀匹配**（`starts_with`），而 `SUPER_ADMIN_PATHS` 含 `"/tenant"`（租户管理，超管专属）。`/tenant-key`.starts_with("/tenant") == true → **被超管名单先吃掉**，结果是「租户管理员无法为自己签发 key」——恰好违背 ADR-057 决策 13 的核心意图（让租户管理员自助开通）。改名的代价只是文档用词，不改名的代价是权限语义错误。`classify_path` 的判定顺序（PUBLIC → SUPER_ADMIN → ADMIN）使这个坑特别隐蔽：它不会报错，只是静默地要求超管。
2. **`/app-key` 必须同时更新 `spec_auth.rs` 的行为**：无需改代码（它读 `ADMIN_PATHS` 常量），但**必须重新 `gen-doc`**，否则 `openapi.yaml` 里 `/app-key/*` 的 `x-auth` 仍是 `jwt`（步骤 08 的收尾项）。
3. **`role_auth` 的 `// selfcheck:ignore-contract` 必须移除**：该标记的注释写明「若未来修改路径白名单/角色规则，需先移除本标记并同步 auth-contract.md」。本步正是修改白名单，标记必须撤下并同步契约（步骤 08）。**这是注释里写明的义务，不是可选项。**
4. **两层权限表达，缺一不可**（ADR-057 理由 8）：路径层（`ADMIN_PATHS`）回答「谁能进这个接口」，handler 层回答「能对哪些租户操作」。单靠路径层无法表达「租户管理员限本租户」；单靠 handler 层等于把接口开放给所有登录用户。
5. **`app_id` 复用是轮换正确性的前提（ADR 未显式覆盖，但为必然推论）**：`app_id` 是 `ext_user_identities` 唯一键的组成部分（ADR-058 决策 4）。若轮换时换了 `app_id`，外部用户的**影子身份会重新开户**——`conversation.user_id` 指向新的影子行，历史会话在旧影子行下，外部平台「丢失」全部历史。故轮换必须复用 `app_id`，且校验它确实已被本租户使用过。
6. **`app_id` 校验走「本租户已有 key 使用过」而非「由调用方自报」**：ADR-057 决策 16 禁止外部自报 `app_id`，理由是「自报会引入重复与冲突」。这里允许管理端指定，但**限定为已存在的值**——排除了「造出新 app_id」的可能性（那正是自报的害处），同时保住了轮换路径。
7. **不提供 `DELETE`**（决策 14）：删除会切断审计链。禁用已能让 key 立即失效（步骤 05 的中间件判 `status`），且保留「曾签发过什么」的记录。若将来需要清理，那是独立的归档决策。
8. **列表端点用自定义 handler 而非 `Resource::list`**：租户过滤条件依赖 `auth.role`（超管不加租户条件、租户管理员强制加），而 `View` 的作用域是**无条件**的（ADR-059 决策 3 明确「不因角色豁免」）。用 `Resource::scoped(AuthScopes::tenant("tenant_id"))` 会把超管也锁在自己租户里，破坏决策 13 的「超管可为任意租户签发/查看」。**这是 ADR-059 的 scope 语义与管理面角色语义的正确分工：scope 管数据隔离，角色管管理广度，两者不混。**
9. **响应体分离为 `AppKeyCreated` 与 `AppKey` 两个类型，而非一个带 `Option<String> secret` 的类型**：类型即契约——`AppKey` 结构上不可能带 `secret`，杜绝「某天在 list 里顺手 clone 一下 secret」的错误。这与 `ProviderMeta` 不含 `api_key` 的既有做法同构（`API-contract.md` §6 DTO 剥离保证）。
10. **审计只记结构化日志、不落 DB**（README 偏差表 #2）：`sys_tenant_keys` 自身的 `status` + 时间戳构成 key 生命周期留痕；签发动作的操作者信息由日志承担。**`secret` 绝不出现在日志字段中**——这是本条唯一必须逐字核对的点。

---

## 验收

```bash
cargo test --lib app_key
cargo test --lib role_auth        # 白名单变更后角色判定用例
cargo run -- gen-doc -o /tmp/openapi.yaml && grep -A2 '/app-key' /tmp/openapi.yaml
```

- [ ] `TenantAdmin` 调 `POST /app-key/create`（不传 `tenant_id`）→ 200，key 归属自身租户
- [ ] `TenantAdmin` 指定他人 `tenant_id` → **403**
- [ ] `SuperAdmin` 指定任意 `tenant_id` → 200
- [ ] 普通用户（`role = user`）调任一 `/app-key/*` → **403**（`ADMIN_PATHS` 生效）
- [ ] `POST /create` 响应含明文 `secret`；`GET /list` 响应**不含** `secret` 与 `secret_hash`
- [ ] `POST /create` 携带已被本租户使用的 `app_id` → 200 且新 key 的 `app_id` 与之一致（轮换路径）
- [ ] `POST /create` 携带从未使用过的 `app_id` → 422
- [ ] `PUT /{id}/disable` 后，用该 key 调开放通道 → 401
- [ ] 日志中检索明文 `secret` 无命中
- [ ] 重新 `gen-doc` 后 `/app-key/list` 的 `x-auth` 为 `admin`
