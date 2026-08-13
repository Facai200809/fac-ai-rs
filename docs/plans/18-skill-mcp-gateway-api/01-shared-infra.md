# 步骤 1：共享基础设施——加密函数下沉 + API DTO + multipart feature + 配置项

> 文件：`src/shared/auth/mod.rs`、`src/agent/external/mcp/store.rs`、`src/shared/schema/skill.rs`、`src/shared/schema/mcp.rs`、`Cargo.toml`、`src/shared/config/loader.rs`、`src/shared/config/config.example.toml`
> 依赖：无（基础类型与基础设施先行）

---

## 目标

为后续 Gateway API 层（步骤 4/5）提供共享前置：将 MCP 加密函数从 `agent` 层下沉到 `shared::auth`（突破依赖方向红线）、定义 Gateway 用的 API DTO、为 axum 启用 multipart feature、新增 `skills-dir` 配置项。

---

## 模块结构

```
src/shared/
├── auth/
│   └── mod.rs                         ← 新增 encrypt_secret / decrypt_secret（从 mcp/store.rs 原样迁移）
├── schema/
│   ├── skill.rs                       ← 新增 SkillApiDTO / UploadSkillResponse
│   └── mcp.rs                         ← 新增 McpApiDTO / CreateMcpRequest / UpdateMcpRequest / McpToolInfo / McpToolListResponse
└── config/
    ├── loader.rs                      ← AgentConfig 新增 skills_dir 字段
    └── config.example.toml            ← 新增 skills-dir 示例

src/agent/external/mcp/
└── store.rs                           ← encrypt/decrypt 改调 shared::auth（删除本地实现）

Cargo.toml                              ← axum 添加 multipart feature
```

---

## 核心定义

### shared/auth/mod.rs（新增加密函数）

> 从 `agent/external/mcp/store.rs` 原样迁移 `init_cipher` / `encrypt_secret` / `decrypt_secret`，可见性从 `pub(crate)` 提升为 `pub`。依赖 `aes-gcm` + `base64` + `hex`（均已在 Cargo.toml 中）。

```rust
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{engine::general_purpose, Engine as _};

/// 从 hex 编码主密钥初始化 AES-256-GCM 密码器
///
/// `key_hex` 为 hex 编码的 32 字节（256 位）主密钥。
fn init_cipher(key_hex: &str) -> anyhow::Result<Aes256Gcm> { { ... } }

/// AES-256-GCM 加密
///
/// 输出格式：base64(nonce || ciphertext)，nonce 为 12 字节随机值。
/// `key_hex` 为 hex 编码的 32 字节（256 位）主密钥。
pub fn encrypt_secret(plain: &str, key_hex: &str) -> anyhow::Result<String> { { ... } }

/// AES-256-GCM 解密
///
/// 输入格式：base64(nonce || ciphertext)
pub fn decrypt_secret(encoded: &str, key_hex: &str) -> anyhow::Result<String> { { ... } }
```

### agent/external/mcp/store.rs（改为调用 shared::auth）

```rust
// 删除 init_cipher / encrypt_secret / decrypt_secret 三个本地函数
// 替换为：
use crate::shared::auth;

// upsert_server 中：
let cipher = auth::encrypt_secret(plain, secret_key)?;

// get_decrypted_secret 中：
let plain = auth::decrypt_secret(&cipher, secret_key)?;
```

### shared/schema/skill.rs（新增 DTO）

```rust
use utoipa::ToSchema;

/// Skill API 响应 DTO（不含 base_dir / location 等内部路径）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SkillApiDTO {
    pub id: i64,
    pub name: String,
    pub description: String,
    /// 来源："builtin" / "tenant"
    pub source: String,
    /// 信任级："high" / "medium" / "low"
    pub trust: String,
    pub enabled: bool,
    pub version: String,
    pub author: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Skill 上传响应
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UploadSkillResponse {
    pub name: String,
    pub description: String,
    pub file_count: usize,
}
```

### shared/schema/mcp.rs（新增 DTO）

```rust
use utoipa::ToSchema;

/// MCP server API 响应 DTO（不含 auth_secret 密文）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct McpApiDTO {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub endpoint: String,
    pub transport: String,
    /// 认证方式："none" / "bearer" / "api_key"
    pub auth_type: String,
    pub enabled: bool,
    /// 运行态："unknown" / "connected" / "failed"
    pub status: String,
    pub last_error: Option<String>,
    pub last_synced_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// MCP server 注册请求
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateMcpRequest {
    pub name: String,
    pub endpoint: String,
    pub description: Option<String>,
    /// 认证方式，默认 "none"
    pub auth_type: Option<String>,
    /// bearer / api_key 时必填（明文，handler 加密后落库）
    pub auth_secret: Option<String>,
}

/// MCP server 更新请求
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateMcpRequest {
    pub description: Option<String>,
    pub endpoint: Option<String>,
    pub auth_type: Option<String>,
    pub auth_secret: Option<String>,
    pub enabled: Option<bool>,
}

/// MCP 工具清单项（inspect 返回）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
}

/// MCP inspect 响应
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct McpToolListResponse {
    pub server_name: String,
    pub status: String,
    pub tools: Vec<McpToolInfo>,
    pub error: Option<String>,
}
```

### shared/config/loader.rs（AgentConfig 新增 skills_dir）

```rust
pub struct AgentConfig {
    // ... 既有字段

    /// 技能目录路径（相对于项目根目录），默认 "skills"
    #[serde(rename = "skills-dir", default = "default_skills_dir")]
    pub skills_dir: String,
}

/// skills-dir 默认值
fn default_skills_dir() -> String {
    "skills".to_string()
}
```

### shared/config/config.example.toml（同步示例）

```toml
[agent]
# 技能目录路径（相对于项目根目录），默认 "skills"
skills-dir = "skills"
```

### Cargo.toml（axum 启用 multipart）

```toml
# 变更前：
axum = "0.8.9"

# 变更后：
axum = { version = "0.8.9", features = ["multipart"] }
```

---

## 调用关系

```
                        加密函数迁移
mcp/store.rs ──────────────────────→ shared/auth/mod.rs
  encrypt_secret()                       pub fn encrypt_secret()
  decrypt_secret()                       pub fn decrypt_secret()
  init_cipher()                          fn init_cipher()
       │                                      ▲
       │ 改为 auth::encrypt_secret()           │ 被 gateway + agent 共用
       │      auth::decrypt_secret()           │
       ▼                                      │
  agent 层内部调用                      gateway handler（步骤 5）
  （upsert / get_decrypted_secret）     调 auth::encrypt_secret()

  ────────────────────────────────────────────────────

                    DTO 定义
gateway handler ──→ shared/schema/skill.rs::SkillApiDTO
  （步骤 4）      ──→ shared/schema/mcp.rs::McpApiDTO
                  ──→ shared/schema/mcp.rs::CreateMcpRequest
                       UpdateMcpRequest / McpToolListResponse
```

---

## 设计要点

1. **加密函数下沉到 shared::auth 的原因**：gateway handler 需要 import 加密函数（步骤 5 MCP add API 需加密 auth_secret），但 gateway → agent 是依赖方向红线（`use crate::agent::...` 在 gateway 中非法）。将加密函数放到 `shared::auth`（已有 argon2 密码哈希），gateway 和 agent 都合法引用，且函数签名零改动（纯迁移）。

2. **SkillApiDTO 与 SkillMeta 分离的原因**：`SkillMeta`（现有）含 `location`（SKILL.md 绝对路径）和 `base_dir`（技能根目录），属于 agent 内部装配信息，不应暴露给 HTTP API 调用方。`SkillApiDTO` 只含前端展示所需字段（id / name / description / source / trust / enabled / version / author / 时间戳），不含内部路径。

3. **McpApiDTO 与 McpServerMeta 分离的原因**：同理，`McpServerMeta` 是 agent 装配用的内部元数据；`McpApiDTO` 是 HTTP API 响应 DTO，额外包含 `id` / `created_at` / `updated_at`（`McpServerMeta` 没有），且不暴露 `auth_secret`。

4. **CreateMcpRequest.auth_secret 用明文 String**：请求 DTO 携带明文密钥，handler 层调 `shared::auth::encrypt_secret` 加密后落库——明文只在"请求输入 → 加密落库"这一瞬时边界存在，不随内部结构传播（对齐 plan 09 步骤 1 设计要点 3 的安全原则）。

5. **axum multipart feature**：步骤 4 Skill 上传 API 需要 `axum::extract::Multipart`，该 extractor 需要 axum 启用 `multipart` feature flag；Cargo.toml 当前未启用，本步骤前置添加。

6. **skills-dir 配置项替代 workspace 派生**：当前 `skills_root` 从 `cfg.agent.workspace.join("skills")` 派生，路径语义模糊（workspace 是沙箱目录，skills 是静态资源，两者耦合不合理）。独立配置项 `skills-dir`（默认 `"skills"`，即项目根目录下）解耦，步骤 2 迁移存储路径时直接引用此字段。

7. **skills_dir 加入 validate() 豁免名单**：`skills_dir` 默认值 `"skills"` 是合法非空字符串，不需要额外豁免——但如果用户配为空字符串，通用校验会拦截。需确认：若用户未配置，serde default 填入 `"skills"`，不会触发空字符串校验，无需加入 `EXEMPT_FIELDS`。
