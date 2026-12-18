# 认证与安全行为契约

> 定义 MAS 系统的认证流程、授权边界和多租户隔离保证。
> 实现在 `src/gateway/middleware/` 和 `src/shared/auth/`。

---

## 1. JWT 生命周期

### 签发

- JWT **MUST** 在 `/auth/login` 端点签发（用户名密码校验通过后）。
- 签发函数：`jwt::issue_token(state, user_id, tenant_id, username)`。
- 密钥来源：`AppState.jwt_secret`（配置项 `[gateway] jwt-secret`），类型为 **`Option<String>`**。
- 有效期：`AppState.jwt_exp_hours`（配置项 `[gateway] jwt-exp-hours`，单位小时）。
- Token 算法：HS256（`Header::default()`）。

> **`jwt_secret` 为 `None` 的语义（ADR-057 决策 7）**：`None` = **本进程不承载 JWT 通道**。
> 只有 `fac open-gateway` 是这一状态（它按配置文件裁剪启动，配置里禁止出现 `jwt-secret`）。
> 此时 `issue_token` **MUST** 返回 `Err`（不签发、不 panic、**MUST NOT** 用空密钥签发）——
> `issue_token` 既被 handler 也被 `#[cfg(test)]` 调用，panic 会击穿 handler 变成 500。

### Claims 结构

```json
{
  "user_id": 1234567890,
  "tenant_id": 1,
  "username": "admin",
  "role": "super_admin",
  "exp": 1722470400
}
```

- `role` 取值：`super_admin` / `tenant_admin` / `user`（静态三角色模型）。

- `exp` 为 UTC 秒级时间戳，**MUST** 等于签发时间 + `jwt_exp_hours * 3600`。

### 验证

- JWT 验证 **MUST** 在全局中间件 `jwt_auth` 中完成（应用到整个 Router）。
- 验证使用 `jsonwebtoken::decode` + `Validation::default()`（校验 `exp` + 签名）。
- 验证失败（缺 token / 格式错误 / 过期 / 篡改）**MUST** 返回 `401 Unauthorized`。
- **fail-closed（ADR-057 决策 6）**：在**非 `PUBLIC_PATHS`** 路径上取不到 `AppState.jwt_secret`
  （即 `None`）时，`jwt_auth` **MUST** 立即返回 `401`——**MUST NOT** 用空密钥验签放行
  （等于自造一个公开签名密钥），也 **MUST NOT** 返回 `500`（500 会暗示「可重试」，把排查
  引向错误方向）。语义是「本进程不提供 JWT 通道 ⇒ 一切 Bearer 凭据都无效」。
  这是「open 进程保留 `role_auth` 作误配兜底」的必需配套：若 `jwt_auth` 被误挂到 open 进程，
  它拿不到密钥，只能全拒。

---

## 2. 请求认证流程

```
HTTP Request 到达
  │
  ├─ 路径命中 PUBLIC_PATHS 白名单？
  │    ├─ 是 → 直接放行（不解析 token）
  │    └─ 否 ↓
  │
  ├─ 提取 Authorization: Bearer <token>
  │    ├─ 缺失 / 格式错误 → 401
  │    └─ 有效 token ↓
  │
  ├─ JWT 验签 + exp 校验
  │    ├─ 失败 → 401
  │    └─ 成功 ↓
  │
  └─ 提取 Claims → 构造 AuthUser → 注入请求扩展
       → 请求继续传递到 handler
```

### Bearer Token 提取

- **MUST** 从 `Authorization` 头提取，前缀 **MUST** 为 `Bearer `（含空格）。
- Token 前后空白 **MUST** 被 trim。
- 缺失 `Authorization` 头或前缀不匹配 → `401`。

---

## 3. 白名单放行

### 公开路径

以下路径前缀 **MUST** 无条件放行（不需要 JWT）：

| 路径前缀 | 说明 |
|----------|------|
| `/auth/login` | 登录端点 |
| `/auth/register` | 注册端点（预留） |
| `/health` | 健康检查 |
| `/open/v1/health` | 开放面健康检查（**机制不同**，见下） |

> **`/open/v1/health` 不走白名单**（ADR-057 决策 4 / 8）：它是开放进程的健康检查端点，
> 由**「不施加鉴权层」**实现，而非加入 `PUBLIC_PATHS` 常量——`build_open_router` 先对业务
> 子 Router 施加 `tenant_key_auth`，**再**合并一个裸的健康检查 Router。
>
> 为什么不合并进 `/chat/health`：后者是内部前端的心跳探测端点，开放清单不含它。
> 若把健康检查放在鉴权层之内，运维监控就必须管 key 分发，反而扩大 key 的暴露面。
>
> 响应体 **MUST NOT** 含版本号、依赖状态等任何内部信息——公网端点不提供指纹。

### 匹配规则

- 使用 **前缀匹配**（`path.starts_with(p)`），而非精确匹配。
- 前缀匹配便于覆盖同一模块下的多个公开端点（如 `/auth/login` + `/auth/register`）。

---

## 4. AuthUser 注入

### 数据流

```
① 内部通道：JWT Claims ──────────────┐
                                     ├─▶ AuthUser → 请求扩展（Request Extensions） → Req.auth
② 开放通道：租户 key + 外部用户标识 ──┘
```

- `AuthUser` **MUST** 由两条通道**并列**产出，且两条通道产出的结构**完全同构**：
  ① `jwt_auth`（JWT 通道，内部面）；② `tenant_key_auth`（租户 key 通道，开放面，ADR-057 决策 1）。
- 下游 handler / 中间件**无法也无需**区分当前 `AuthUser` 来自哪条通道——**MUST NOT** 新增
  「外部用户走另一套判定」的分支（ADR-058「业务层零改动」的落地点，ADR-059 的作用域随即自动生效）。
- 两条通道**MUST NOT** 同时生效于同一请求：它们挂在不同的进程与不同的 Router 层上
  （见 §11「开放面隔离」）。同一进程内 `AuthUser` 只有一个来源。

### 为什么不放 AppState

`AppState` 经 `router.with_state()` 注入一次，所有并发请求共享同一份。
「当前登录用户」是每请求数据，放共享 State 会导致**用户串号**。
因此 **MUST** 使用请求扩展（request extensions）传递。

### AuthUser 结构

```rust
pub struct AuthUser {
    pub user_id: i64,
    pub tenant_id: i64,
    pub username: String,
    pub role: UserRole,
}
```

- 只保留业务必需字段，**MUST NOT** 携带敏感信息（如 `password_hash`）。

### 访问方式

| 方法 | 返回类型 | 适用场景 |
|------|----------|----------|
| `req.auth()` | `Result<&AuthUser, ApiError>` | 受保护端点（无 token → 401） |
| `req.auth_opt()` | `Option<&AuthUser>` | 公开端点（如登录后返回用户信息） |

---

## 5. 多租户强制隔离

### 数据写入

- Create 端点的 `tenant_id` **MUST** 从 `AuthUser.tenant_id` 填充。
- `active_from_body_tenant!` 宏 **MUST** 在构造 `ActiveModel` 时设置 `tenant_id = auth.tenant_id`。
- 客户端请求体 **MUST NOT** 包含 `tenant_id` 字段（DTO 定义中不含此字段）。

### 用户身份写入（ADR-016）

- 绑定资源归属的 `user_id` **MUST** 从 `AuthUser.user_id` 填充，**MUST NOT** 从请求体读取。
- Create 请求 DTO（`CreateXxxRequest`）**MUST NOT** 包含 `user_id` 字段。
- handler 构造 ActiveModel 时 **MUST** 使用 `auth.user_id`，与 `tenant_id` 处理方式完全对齐。
- 此约束适用于所有「资源属于某用户」的 Create 端点（如 `POST /conversation/create`）。

### 数据读取

- 同一资源的归属作用域 **MUST** 单点声明（`AuthScopes`），由该资源的 `View::List` /
  `View::Detail` / `View::Update` / `View::Delete` **共用同一份声明**（ADR-059 决策 1）；
  **MUST NOT** 由各 View 各自声明，也 **MUST NOT** 存在第二条声明路径。
- `View::List` / `View::All` **MUST** 强制追加其资源声明的作用域过滤（查询参数无法覆盖）；
  未声明作用域的资源按其显式声明（`AuthScopes::none()`）不追加任何归属过滤。
- **可见性等价**：`View::List` 可见的资源 **MUST** 可按 ID 访问；`View::List` 不可见的资源
  **MUST NOT** 可访问（详情 / 更新 / 删除一律不可访问）。
- 不可见 **MUST** 返回 `404`，**MUST NOT** 用 `403` 区分「不存在」与「无权」（不泄露资源存在性）。
- 归属作用域 **MUST** 无条件强制，**MUST NOT** 因角色豁免（与 `View::List` 现状一致）。
  `conversation` 的作用域为 `tenant_id + user_id`，故管理员在详情 / 更新 / 删除接口上
  同样只能访问本人名下的会话。
- 每个资源的「无归属作用域」**MUST** 显式声明为 `AuthScopes::none()` 并在资源装配处注明理由，
  **MUST NOT** 依赖隐式默认（ADR-059 决策 4）。
- `View::Create` 不在本语义内：其归属由 `AuthUser` 填充（见「数据写入」）。
- 用户 **MUST NOT** 能通过 API 访问其他租户的数据。

### 剩余已知限制（收敛后）

- **`message` 资源无归属作用域**：`GET` / `PUT` / `DELETE /message/{id}` 对任意登录用户可达
  任意租户的消息行——其 `View::List` 本身仅按 `conversation_id` 过滤、未声明作用域，故按
  ADR-059 决策 4 维持现状；另 `message` 的 `Create` 只填 `auth.tenant_id`、
  **不校验 `conversation_id` 归属**。这属于「**收紧**」而非「对齐」，**需另立决策**闭合。
- **`/tenant` 结构性豁免**：`sys_tenants` 是全仓唯一非多租户表（无 `tenant_id` 列），
  租户作用域在物理上不适用；该资源已由 `SUPER_ADMIN_PATHS` 限定为超管接口。
- **与 `/media` 的差异显式并存**：`/media` 允许同租户管理员跨用户读取产物
  （ADR-028 Q1，见下节），本节的「不因角色豁免」不适用于该豁免。结果是「管理员下载得到
  产物、打不开他人会话详情」。该组合是 ADR-059 负面后果 2 明确接受的状态，
  **MUST NOT** 静默统一，如需一致须独立修订 ADR-028。

### 产物文件读取归属（`/media`，ADR-028 Q1）

- `/media` 为非公开路径：`jwt_auth` 全局中间件 **MUST** 验签（缺 token 401），`role_auth` 默认放行。
- 会话归属校验 **MUST**：conversation 存在 + `tenant_id` 匹配 + `user_id` 匹配；不满足 **MUST** 返回 401 / 404（不泄露资源存在性）。
- **管理员豁免（用户决策 Q1，与 `chat_run` 纯 user_id 校验的显式差异）**：`SuperAdmin` / `TenantAdmin` 角色 **MAY** 跨用户读取**本租户**内的会话产物（便于管理侧预览任意会话产物）；该豁免 **MUST** 仅限同租户（tenant_id 匹配仍强制）。
- 路径越界（`..` 穿越 / workspace 外绝对路径）与类型不在产物**展示**白名单（md / json / html / svg / pptx / ppt / xlsx / xls / pdf / docx / doc / csv，排除 ts/tsx/js/py/pyc 脚本类，ADR-044）**MUST** 一律返回 404（不泄露路径存在性，ADR-028 负面后果缓解）。

### 租户 key 通道（ADR-057）

开放通道的凭据**MUST**是租户级 key，而非用户级 token——它代表「某个外部应用」而非「某个人」。

**请求头契约**（头名**固定不可配**，见 api-contract 的「外部平台接入头契约」）：

| 头 | 必填 | 语义 |
|---|---|---|
| `X-Tenant-Key` | **MUST** | `<key_id>.<secret>`，由 `/app-key/create` 一次性下发 |
| `X-External-User-Id` | **MUST** | 外部平台侧的用户标识（经规范化，见下节） |
| `X-External-User-Name` | MAY | 展示名，用作影子账号 `display_name` 的开户快照 |

> **不复用 `Authorization` 头**（ADR-057 决策 1）：同一头承载两种语义（Bearer 用户 token /
> 租户 key）会让「这是谁」与「这是哪个应用」在中间件层不可区分，权限判定必然走样。

**校验流程**（`tenant_key_auth` 中间件，ADR-057 决策 1 / 3）：

1. 取 `X-Tenant-Key` → 缺失 / 非 UTF-8 / 结构非法（段数 ≠ 2、任一段为空）→ **401**
2. 查 `sys_tenant_keys`（按 `key_id` + 软删过滤）→ 未命中 → **401**
3. 状态与过期判定（`status != active` 或已过期）→ **401**
   - 状态语义在 Rust 层判定，**MUST NOT** 下推成 SQL 条件：`status = 'active'` 进 WHERE 会让
     「key 不存在」与「key 被禁用」在 SQL 层合并，管理端列表将无法展示禁用态的 key（审计需要）。
4. `sha256(secret)` 与 `secret_hash` **常量时间**比对 → 不等 → **401**
5. 取 `X-External-User-Id` → 缺失 / 规范化失败 → **401**
6. 取 `X-External-User-Name`（可选）作 `display_name`
7. 解析或开户影子身份（见下节）→ 开户关闭且未开户 → **401**
8. 注入 `AuthUser { user_id, tenant_id, username, role: User }` → 放行

**失败语义（安全硬约束）**：

- 上述 1–5、7 步的**所有**失败 **MUST** 一律返回 `401`，且**响应体为空**——**MUST NOT** 在
  状态码或响应体上区分「key 不存在 / 已禁用 / 已过期 / secret 错误 / 标识非法」。
  `key_id` 本身不是秘密（明文落库、可索引），但它**是否已签发**是；差异化错误信息等于把
  「随机猜 `key_id`」变成可枚举。
- 唯一例外是**内部故障**：DB 访问失败 **MUST** 返回 `500`（`Internal`），与认证失败明确区分——
  把故障伪装成 401 会让运维在「key 配错了」的方向上排查。
- `secret` 明文 **MUST NOT** 出现在任何日志、错误信息、响应体中（唯一例外是签发响应一次）。

**身份与角色**：

- key 的粒度是 **`(tenant_id, app_id)`**（ADR-057 决策 2）——`AuthUser.tenant_id` 取自 **key 行**
  （**MUST NOT** 取自任何请求头或请求体），`app_id` 取自 key 行并作为外部身份的隔离维度。
- 注入的 `AuthUser.role` **MUST** 恒为 `User`（硬编码，**MUST NOT** 从库读取）。
  理由：影子账号是自动创建的，角色一旦可来自库，就等于给「自动建号」开了一条提权路径；
  更具体地，命中 `/media` 的管理员豁免分支即可跨用户读取本租户全部产物（ADR-058 负面后果 1 /
  ADR-057 负面后果 3）。若将来需要「外部管理员」，那是**新决策**，不是改一行读取。

**开户开关**：

- `external_auto_provision` 来自配置 `[open] external-auto-provision`（ADR-058 决策 7），
  经 `AppState` 传入中间件。`false` 时**未开户**的外部标识一律 401、**MUST NOT** 新建任何
  `sys_users` / `ext_user_identities` 行；**已开户**的标识仍可正常使用（本开关只关「自动开户」，
  不是「关闭整个通道」）。
- 只有开放进程会读到该字段；其余进程恒 `false`（它们不挂 `tenant_key_auth`）。

### 外部身份与影子账号（ADR-058）

| 维度 | 保证 |
|---|---|
| 外部身份 → 内部身份的载体 | `ext_user_identities` 映射行：`(tenant_id, app_id, external_user_id)` **唯一**（部分唯一索引，`WHERE deleted_at IS NULL`），指向 `sys_users.id` 的影子行 |
| 影子行标记 | `sys_users.kind = external`；管理面创建的账号恒 `platform` |
| 幂等 | 同一 `(tenant_id, app_id, external_user_id)` 反复调用**MUST** 只产生一行映射与一行影子账号（并发首调由唯一索引 + 冲突重查仲裁） |
| 隔离维度 | 不同租户 / 不同 `app_id` 下的同一 `external_user_id` **MUST** 视为**不同身份**，各建各的影子行（ADR-058 决策 5） |

**影子账号模型**：

- 影子行是**普通 `sys_users` 行**——归属、列表隔离、产物归属、审计全部复用既有
  `user_id + tenant_id` 机制，这正是选影子账号方案的全部价值（业务层零改动）。
- 影子用户名 **MUST** 为 `ext__{tenant_id}__{app_id}__{external_user_id}`（以 `__` 分段，ADR-058
  决策 8）。`sys_users.username` 是**全局唯一**（非 `(tenant_id, username)`），故三段拼接构造
  全局唯一命名空间；**MUST NOT** 为此改动唯一约束。
- 影子行的 `password_hash` **MUST** 为哨兵常量 `!external-no-login`——它**不是合法的 argon2 PHC
  字符串**，`verify_password` 对其返回 `Err` 而非 `Ok(false)`。
- 影子行 `role` **MUST** 恒为 `user`，与 `kind` **正交**（ADR-058 决策 3）：`kind` 回答
  「身份从哪来」，`role` 回答「能做什么」。外部身份恒为普通用户，**MUST NOT** 因为「是外部来的」
  就获得任何额外权限，也 **MUST NOT** 因为「是影子行」就被降级到业务层看不见的位置。

**`external_user_id` 规范化**（ADR-058 负面后果 3 的收口）：

- 规范化 **MUST** 仅做「字符集 + 长度」约束，**MUST NOT** 做语义改写（大小写折叠、内部空白
  归一等）——改写会让同一用户的两次调用落到两个影子账号，比拒绝更糟。
- 拒绝（返回 `None` → 401，不建号）的输入：空串 / 全空白；长度 > 200；含 `__`；含控制字符或
  非可见 ASCII 字符。
- **`__` 是硬禁止字符**：影子用户名以 `__` 做三段分隔，标识里含 `__` 会让 `ext__1__app_x__a__b`
  无法反推「哪部分是 `external_user_id`」。选禁止而非转义，是为了让影子用户名在运维排查时可肉眼解析。
- **`.` 不是禁止字符**（2026-09-29 随 ADR-058 决策 8 修订）：分段符改 `__` 后 `.` 降为普通可见
  字符，**MUST** 原样放行——这正是本次修订的目的（含 `.` 的外部标识此前无法接入）。

**不可登录性（ADR-058 决策 6）**：

- 影子账号**MUST NOT** 能通过 `POST /auth/login` 登录，且这**MUST**是**显式规则**，
  **MUST NOT** 依赖「密码哈希恰好不可校验」这一隐式保证。
- `login_handler` **MUST** 在 **`verify_password` 之前**按 `kind` 拒绝：
  查到用户后立即判 `kind == external` 即返回 `Unauthorized("用户名或密码错误")`。
  顺序是硬约束——哨兵值不是合法 PHC，`verify_password` 返回 `Err`，经 `?` 会变成 `500`，
  既不安全（暴露「该用户存在」）又给出错误状态码。
- 拒绝文案 **MUST** 与「用户不存在 / 密码错误」**完全一致**，状态码一致（同 401）——
  否则等于对外提供一个「该用户名是外部影子身份」的枚举接口。
- `kind` 判定 **MUST NOT** 写进 `jwt_auth`：影子账号永远拿不到 JWT，那是死代码。

**开户审计（ADR-058 负面后果 2 的缓解项）**：

- 开户动作的审计载体是**结构化日志**（`tracing::info!`，字段含 `tenant_id` / `app_id` /
  `external_user_id` / 影子 `user_id`），**MUST NOT** 落 DB（无独立审计表，本期决策）。
- **只记「真正新建身份」的分支**：幂等复用与并发落败不记——否则同一标识每次请求刷一条日志。
- DB 侧留痕由 `ext_user_identities.created_at` 与影子行 `created_at` 承担。

### 管理面过滤与写路径守卫

外部影子身份**MUST NOT** 污染管理视图，也**MUST NOT** 可被管理面改写或删除。
`kind = platform` 恒定过滤由 `admin_scope_filters` 单点组装、**全部管理端点（含 Detail）共用**
（ADR-066 决策 4 取代了 ADR-058 决策 10 的「按 ID 查看影子行」排查通道——排查外部身份直连数据库）：

| 端点 | 保证 | 依据 |
|---|---|---|
| `GET /user/list` | **MUST** 恒定追加 `kind = platform` 过滤（查询参数无法覆盖） | ADR-058 决策 10 |
| `POST /user/create` | **MUST** 显式置 `kind = platform`（不依赖 DB 默认值） | ADR-058 决策 10 的对称面 |
| `PUT /user/{id}` | **MUST** 恒定过滤 `kind = platform`；影子行一律 `404` | ADR-058 决策 3 的必要强制 |
| `DELETE /user/{id}` | **MUST** 恒定过滤 `kind = platform`；影子行一律 `404` | 同上 |
| `GET /user/{id}` | **MUST** 恒定过滤 `kind = platform`；影子行一律 `404`（与 List 同源，ADR-059 决策 2） | ADR-066 决策 4 |

> **写路径守卫为什么是必需的**（README 偏差表 #5）：影子行若被管理面改写角色，即可命中
> `/media` 的管理员豁免分支跨用户读取本租户全部产物（ADR-058 负面后果 1）；若被**软删**，
> `ext_user_identities` 的映射行仍在 → 该外部身份将**永久 500 且无法重新开户**。
> 二者都是不可逆的越权路径，故写入路径必须与列表**同等**强约束。

> **过滤单点组装**（ADR-066）：`kind` 过滤与租户 / 角色隔离条件集中在
> `admin_scope_filters`（`gateway/handler/business/user.rs`），五个端点共用——
> 列表可见 = 按 ID 可见 = 可改可删。新增管理面用户端点时**必须**复用该函数。

### 管理面租户与角色隔离（ADR-066）

| 保证 | 说明 |
|---|---|
| **`/user` 租户 + 角色隔离** | `TenantAdmin` 的可见与管理对象**恒定**为本租户内 `role = user` 的普通用户（本租户的 `tenant_admin` / `super_admin` 账号对其不可见也不可管，按 ID 访问一律 `404`）；`SuperAdmin` 跨租户全量，行为不变 |
| **`/group` / `/access-log` / `/agent-log` 租户隔离** | `TenantAdmin` 仅本租户可见可管（经 `AuthScopes::tenant_unless_super`，框架级注入）；`SuperAdmin` 全量 |
| **管理员角色授予/回收仅超管** | `POST /user/create` 与 `PUT /user/{id}` 的 `role` 字段对 `TenantAdmin` **静默忽略**（恒置/保持 `user`）；`tenant_admin` / `super_admin` 的授予与回收仅 `SuperAdmin` 可操作 |
| **不可见 = 不存在** | 越界访问一律 `404`，不得用 `403` 区分「不存在」与「无权」（对齐 ADR-059 决策 2） |

> **为什么角色字段是静默忽略而非 422**：调用方语义最简（同一请求体在两种角色下都可用），
> 契约已在 OpenAPI 与本表显式标注；若需强提示可另行决策。

### key 的签发与审计（ADR-057）

| 保证 | 说明 |
|---|---|
| **一次性显示** | 明文 `secret` **MUST** 仅在 `POST /app-key/create` 的响应中出现一次，此后不可找回（ADR-057 决策 14） |
| **只存哈希** | 落库 **MUST** 仅存 `sha256(secret)` 的 hex（`secret_hash`，定长 64）；**MUST NOT** 存明文、**MUST NOT** 存可逆密文 |
| **无原地重置** | **MUST NOT** 提供「重置 secret」能力——处置路径只有「新建一把（轮换）」或「禁用」 |
| **无删除** | **MUST NOT** 提供 `DELETE`——删除会切断「曾签发过哪些 key」的审计链；禁用是唯一下线手段 |
| **热路径用快哈希** | 校验用 SHA-256 + 常量时间比较，**MUST NOT** 用 argon2：key 校验在每请求热路径上，argon2 的刻意慢正是这里不能接受的 |
| **不写 `last_used_at`** | 每请求 UPDATE 是写放大；调用侧可观测性由访问日志承担 |

**签发审计**（ADR-057 负面后果 7）：

- 载体为**结构化日志**（`tracing::info!`，字段含操作者 `user_id` / 操作者 `tenant_id` /
  目标 `tenant_id` / `key_id` / `app_id` / `name` / `expires_at`），**MUST NOT** 落 DB。
- **`secret` 明文 MUST NOT 出现在日志字段中**——这是本项唯一必须逐字核对的点。
- DB 侧留痕由 `sys_tenant_keys` 自身的 `status` + 时间戳承担（key 生命周期可见）。

**secret 生成**：

- **MUST** 取自 CSPRNG（`/dev/urandom`，32 字节 = 256 位）；**MUST NOT** 使用任何可推导构造
  （自增 ID / 时间戳 / 由 `app_id` 派生）。
- 生成失败（熵源不可读）**MUST** 向上传播为错误，**MUST NOT** panic。


---

## 6. 密码安全

### 存储

- 密码 **MUST NOT** 明文存储。
- 密码哈希 **MUST** 使用 argon2 算法（PHC 格式字符串）。
- 哈希函数：`shared::auth::hash_password(password) → String`。
- 验证函数：`shared::auth::verify_password(password, phc_hash) → bool`。

### 登录校验

- 用户不存在和密码错误 **MUST** 返回相同的错误文案。
- 密码哈希字段 `password_hash` **MUST NOT** 出现在任何 DTO / API 响应中。

### CLI 管理员创建

- `cargo run -- admin add-admin` 通过交互式终端输入创建超级管理员。
- 密码输入 **MUST** 使用 `rpassword` 安全输入（不回显到终端）。
- **MUST** 要求密码确认（两次输入一致）。
- 超级管理员默认 `tenant_id = 1`。

---

## 7. MCP 密钥加密（ADR-009 / ADR-024）

### 加密函数

- MCP server 的 `auth_secret`（Bearer / API Key）**MUST** 加密存储，**MUST NOT** 明文落库。
- 加密函数：`shared::auth::encrypt_secret(plain, key_hex) → String`（AES-256-GCM）。
- 解密函数：`shared::auth::decrypt_secret(encoded, key_hex) → String`。
- 输出格式：`base64(nonce || ciphertext)`，nonce 为 12 字节随机值。
- 主密钥 `key_hex` 来自配置 `[agent] mcp-secret-key`（hex 编码 32 字节）。

### Gateway API 管理通道（ADR-024）

- `POST /mcp/create` **MUST** 先做连接测试（一次性 rmcp 握手），成功后加密密钥落库。
- `GET /mcp/{id}/inspect` **MUST** 解密密钥后做连接测试，返回工具清单。
- 密钥明文 **MUST NOT** 出现在 API 响应、日志、错误信息中。
- gateway handler 直接操作 `agent_mcp_server::Entity`（与 CLI 共用同一 DB 真相源）。

---

## 8. 角色鉴权

### 静态三角色模型

系统不使用 RBAC 权限表，角色固定为三种：

| 角色 | DB 值 | 权限范围 |
|------|--------|----------|
| 超级管理员 | `super_admin` | 全部接口（含跨租户操作）；管理面资源跨租户全量 |
| 租户管理员 | `tenant_admin` | 租户内管理接口 + 普通接口；管理面资源仅本租户（`/user` 进一步仅 `role = user` 的普通用户，ADR-066） |
| 普通用户 | `user` | 普通业务接口 |

### 路径级权限控制

角色鉴权在 `role_auth` 中间件中实现（JWT 认证之后执行）：

| 路径前缀 | 可访问角色 |
|----------|----------|
| `/tenant` | 超级管理员 |
| `/llm` | 超级管理员（ADR-033：LLM provider/model 详读写为平台级操作） |
| `/user`, `/group`, `/access-log`, `/agent-log`, `/app-key` | 超级管理员 + 租户管理员 |
| 其他（`/conversation`, `/message`, `/memory` 等） | 所有已认证用户 |
| `/auth/login`, `/health` 等公开路径 | 无需认证 |

> **`/app-key` 必须登记**（ADR-057 决策 13）：`role_auth` 是**默认放行**的白名单机制，
> 未登记的路径对所有已登录用户放行。漏登记的后果不是「租户管理员用不了」，而是
> **任何登录用户都能给自己签发租户 key**。
>
> **路径名取 `/app-key` 而非 `/tenant-key`**（ADR-057 待回填的修订项）：本表与
> `SUPER_ADMIN_PATHS` 都是**前缀匹配**，而 `SUPER_ADMIN_PATHS` 含 `"/tenant"`
> ——`/tenant-key`.starts_with("/tenant") 为真，会被超管名单**先**吃掉，结果是
> 「租户管理员无法为自己签发 key」，恰好违背决策 13 让租户管理员自助开通的意图。
>
> **两层权限缺一不可**（ADR-057 理由 8）：路径层（本表）回答「谁能进这个接口」，
> handler 层回答「能对哪些租户操作」（`TenantAdmin` 仅本租户、`SuperAdmin` 任意，
> 跨租户越权 **MUST** 返回 `403`）。单靠路径层无法表达「限本租户」；单靠 handler 层
> 等于把接口开放给所有登录用户。

- 权限不足 **MUST** 返回 `403 Forbidden`。
- 公开路径无 `AuthUser`（由 `jwt_auth` 白名单放行），`role_auth` 直接放行。

---

## 9. 配置依赖

认证行为依赖以下配置项：

| 配置项 | 段 | 类型 | 说明 |
|--------|----|------|------|
| `jwt-secret` | `[gateway]` | `Option<String>` | JWT 签名密钥。`None`（键整体省略）= 本进程不承载 JWT 通道（**MUST NOT** 用空串代替省略） |
| `jwt-exp-hours` | `[gateway]` | i64 | JWT 有效期（小时，**MUST** > 0） |
| `external-auto-provision` | `[open]` | bool | 外部身份自动开户开关，默认 `true`（ADR-058 决策 7）；仅开放进程读取 |
| `host` / `port` | `[open]` | String / u16 | 开放进程的独立监听地址（ADR-057 决策 8） |

- 配置在 `AppConfig::validate_for(role)` 中**按进程角色**校验（`validate()` 等价于
  `ProcessRole::Gateway` 的薄封装），非法值打印**全部**错误后 `exit(1)`。
- 角色口径的实质差异（见下章）：`Gateway` / `Worker` / `Agent` / `Maintenance` 要求
  `jwt-secret` **存在**；`OpenGateway` **要求它缺失**。
- 密钥 **MUST NOT** 在日志中打印完整明文。

---

## 10. 进程角色与配置裁剪（ADR-057 决策 7）

「open 进程不持有内部密钥」**MUST** 是配置校验强制的**双向**约束，而非运维承诺。

### ProcessRole 五角色

| 角色 | 子命令 | 配置口径 |
|---|---|---|
| `Gateway` | `fac gateway` | 全量配置；`jwt-secret` **必填** |
| `OpenGateway` | `fac open-gateway` | 裁剪配置；**不得持有** `jwt-secret` |
| `Worker` | `fac worker` | 需 agent 段与 LLM 私钥 |
| `Agent` | `fac agent` | 同 Gateway 口径 |
| `Maintenance` | `migration` / `admin` / `skill` / `mcp` / `test` / `gen-doc` / `doc-mcp-server` | 同 Gateway 口径 |

- 角色是**装载与校验维度**，**不是**运行时 ACL——它只回答「这个进程按哪些必填项装载配置」。
- 角色由**子命令**决定，故 CLI 解析 **MUST** 上提到配置校验之前
  （`main.rs`：`AppConfig::from_file` → `Cli::parse` → `validate_for(cli.role())` → `cli::run`）。
- 角色枚举定义在 `shared/config/`（叶子模块），「子命令 → 角色」的映射在 `cli/`
  ——`shared/config` **MUST NOT** 依赖 `cli`（依赖方向红线）。

### `OpenGateway` 的三条专属校验

1. **正向**：`[open]` 段**必须存在**（否则无法确定监听地址）
2. **反向（关键）**：`gateway.jwt-secret` **必须为 `None`**——存在即**拒绝启动**，
   文案指向 ADR-057 决策 7 并提示「若确需内网网关，请用 `fac gateway` 启动」
3. **正向**：`agent.workspace` **必须非空**（与 Worker 共享 workspace 是 `/media` 与 `/upload`
   的硬前提，ADR-057 决策 9）

> **核心是「要求缺失」，不是「允许缺失」**：若只把字段改可选，运维拿完整 `config.toml` 仍能
> 启动 open 进程，密钥面收敛白做。校验必须双向。
>
> **`Option<String>` + 语义校验天然免于「非空」检查**：校验遍历的是序列化后的 JSON，
> `None` 不产生键，自然不会命中非空校验，故**无需**为 `jwt-secret` 添加豁免表条目。
>
> **`[gateway]` 段在 open 进程里保留占位值**：它是必填段（无整体 `serde(default)`），
> 填占位值的成本只是模板里几行注释；本计划**不做**按角色的字段级白名单。

### 功能面字段保持 `String`（本计划的显式取舍）

- `skills_dir` / `skill_import_staging` **保持 `String`**，open 侧填占位值——它们是**功能面**
  路径而非**密钥面**：open 进程不挂技能路由，这两个字段**永不被读**。
- 与 `jwt_secret` 的差异恰好说明取舍标准：**只看「是否可能被真实读取」**。只有 `jwt_secret`
  存在「误挂中间件即被真实读取」的运行期风险，故只有它值得类型化。

> ⚠️ 配置模板 `deploy/config.open.toml.example` 里 `jwt-secret` **必须整体省略该键**
> （不是置空串）：省略即 `None`，置空串会得到 `Some("")`，会被判为「持有了密钥」而拒绝启动。

---

## 11. 开放面隔离（ADR-057 决策 3 / 6 / 8）

### 「不挂载」而非「过滤」

- 开放进程的管理面**MUST**在物理上不存在：`build_open_router` **MUST NOT** 调用全量
  `namespaces()`，管理面 handler 未被链接进该 Router。
- **MUST NOT** 采用「挂载全部路由再按路径过滤/拦截」的做法——过滤是运行时判定，
  漏一条规则即泄露一个接口；不挂载是**可静态检查**的事实，且验收可直接断言 404。
- 开放子集由 `OPEN_ENDPOINTS` 常量**单点声明**（8 条），路由装配 / OpenAPI 生成 / 测试断言
  三处读同一份常量；**MUST NOT** 存在第二份开放端点清单。

### `role_auth` 保留在开放面（兜底）

- 开放面 **MUST** 保留 `role_auth` 层：租户 key 通道注入的角色恒为 `User`，而 `/open/v1/*`
  不以任何白名单前缀开头 → 该层**日常恒放行，成本为零**。
- 它的价值是兜底：若将来有人误把管理面 Namespace 加进开放子集，`/user` 这类路径会在路径层
  被拦（且此时 `AuthUser` 来自 key 通道、角色为 `User` → `403`）。
  **这是「成本为零的兜底」，不是冗余。**

### 不挂 Swagger 与开放面健康检查

- 开放进程 **MUST NOT** 挂载 Swagger UI 与 `/api-docs/openapi.json`——把接口地图挂到公网
  等于给扫描者导航。`/open/v1/swagger-ui`、`/open/v1/api-docs/openapi.json` **MUST** 返回 404。
- 开放面健康检查在 `/open/v1/health`，**在鉴权层之外**（见 §3）。
- 交付外部平台的接口文档走离线生成：`fac gen-doc --profile open`（见 api-contract）。

### 进程密钥面与 workspace 共享

- 开放进程的 `AppState` **MUST** 三者为 `None`：`jwt_secret`、`mcp_secret_key`、`llm_pubkey_pem`
  ——它既不签 JWT、不管理 MCP，也不写 LLM 资源（`/llm` 不在开放子集）。
- 开放进程 **MUST** 与 Worker 共享**同一** `workspace_root`（ADR-057 决策 9）：
  `/upload` 写、`/media` 读、agent 产物落盘三者必须落在同一目录，`/media` 才可能命中文件。
- 开放进程 **MUST** 使用独立的 snowflake `node_id`（相对配置值 `+16`，Worker 用 `+8`）
  ——它**会写库**（建影子身份、建会话、写 `agent_run_jobs`），共用 `node_id` 会产出相同 ID
  并触发主键冲突（ADR-050 的真实事故）。
