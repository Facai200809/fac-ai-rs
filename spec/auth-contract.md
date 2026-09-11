# 认证与安全行为契约

> 定义 MAS 系统的认证流程、授权边界和多租户隔离保证。
> 实现在 `src/gateway/middleware/` 和 `src/shared/auth/`。

---

## 1. JWT 生命周期

### 签发

- JWT **MUST** 在 `/auth/login` 端点签发（用户名密码校验通过后）。
- 签发函数：`jwt::issue_token(state, user_id, tenant_id, username)`。
- 密钥来源：`AppState.jwt_secret`（配置项 `[gateway] jwt-secret`）。
- 有效期：`AppState.jwt_exp_hours`（配置项 `[gateway] jwt-exp-hours`，单位小时）。
- Token 算法：HS256（`Header::default()`）。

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

### 匹配规则

- 使用 **前缀匹配**（`path.starts_with(p)`），而非精确匹配。
- 前缀匹配便于覆盖同一模块下的多个公开端点（如 `/auth/login` + `/auth/register`）。

---

## 4. AuthUser 注入

### 数据流

```
JWT Claims → AuthUser → 请求扩展（Request Extensions） → Req.auth
```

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

- `View::List` 和 `View::All` **MUST** 自动追加 `tenant_id = auth.tenant_id` 过滤条件。
- 用户 **MUST NOT** 能通过 API 访问其他租户的数据。
- `View::Detail` / `View::Update` / `View::Delete` 当前按 `id` 精确查找，未强制 tenant_id（已知限制）。

### 产物文件读取归属（`/media`，ADR-028 Q1）

- `/media` 为非公开路径：`jwt_auth` 全局中间件 **MUST** 验签（缺 token 401），`role_auth` 默认放行。
- 会话归属校验 **MUST**：conversation 存在 + `tenant_id` 匹配 + `user_id` 匹配；不满足 **MUST** 返回 401 / 404（不泄露资源存在性）。
- **管理员豁免（用户决策 Q1，与 `chat_run` 纯 user_id 校验的显式差异）**：`SuperAdmin` / `TenantAdmin` 角色 **MAY** 跨用户读取**本租户**内的会话产物（便于管理侧预览任意会话产物）；该豁免 **MUST** 仅限同租户（tenant_id 匹配仍强制）。
- 路径越界（`..` 穿越 / workspace 外绝对路径）与类型不在产物**展示**白名单（md / json / html / svg / pptx / ppt / xlsx / xls / pdf / docx / doc，排除 ts/tsx/js/py/pyc 脚本类，ADR-044）**MUST** 一律返回 404（不泄露路径存在性，ADR-028 负面后果缓解）。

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
| 超级管理员 | `super_admin` | 全部接口（含跨租户操作） |
| 租户管理员 | `tenant_admin` | 租户内管理接口 + 普通接口 |
| 普通用户 | `user` | 普通业务接口 |

### 路径级权限控制

角色鉴权在 `role_auth` 中间件中实现（JWT 认证之后执行）：

| 路径前缀 | 可访问角色 |
|----------|----------|
| `/tenant` | 超级管理员 |
| `/llm` | 超级管理员（ADR-033：LLM provider/model 详读写为平台级操作） |
| `/user`, `/group`, `/access-log`, `/agent-log` | 超级管理员 + 租户管理员 |
| 其他（`/conversation`, `/message`, `/memory` 等） | 所有已认证用户 |
| `/auth/login`, `/health` 等公开路径 | 无需认证 |

- 权限不足 **MUST** 返回 `403 Forbidden`。
- 公开路径无 `AuthUser`（由 `jwt_auth` 白名单放行），`role_auth` 直接放行。

---

## 9. 配置依赖

认证行为依赖以下配置项（`config.toml` `[gateway]` 段）：

| 配置项 | 类型 | 说明 |
|--------|------|------|
| `jwt-secret` | String | JWT 签名密钥（**MUST NOT** 为空） |
| `jwt-exp-hours` | i64 | JWT 有效期（小时，**MUST** > 0） |

- 配置在 `AppConfig::validate()` 中校验，非法值直接 `exit(1)`。
- 密钥 **MUST NOT** 在日志中打印完整明文。
