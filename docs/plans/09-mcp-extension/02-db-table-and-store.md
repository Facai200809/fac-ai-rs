# 步骤 2：agent_mcp_servers 表 + 租户级管理存储

> 文件：`src/migration/m20260807_000004_agent_mcp_servers.rs`、`src/shared/models/agent.rs`、`src/agent/external/mcp/store.rs`
> 依赖：[步骤 1](./01-config-and-schema.md)

---

## 目标

新增 `agent_mcp_servers` 元数据表（多租户 MCP server 管理），提供 agent 层高层读写函数（增删改查 + 状态回写），实现 ADR-009 决策 1 的"DB 建表 + 增删改查"管理面。

---

## 模块结构

```
src/migration/
└── m20260807_000004_agent_mcp_servers.rs   ← 新增建表迁移（mod.rs 登记；000003 已被 plan 08 占用）

src/shared/
└── models/agent.rs                         ← 新增 AgentMcpServer Entity（entity_base_with_tenant!）

src/agent/external/mcp/
└── store.rs                                ← 新增高层函数（管理路径专用；mod.rs 登记）
```

---

## 核心定义

### 迁移：agent_mcp_servers 表

```rust
//! 增量迁移：`agent_mcp_servers` 建表（多租户 MCP server 元数据）。

/// 字段（entity_base_with_tenant 四固定字段 + 业务字段）：
/// - id: i64 PK（雪花）
/// - tenant_id: i64（租户隔离）
/// - name: VARCHAR(64)（server 名，唯一约束：tenant_id + name + deleted_at）
/// - description: TEXT
/// - endpoint: VARCHAR(512)（Streamable HTTP URL）
/// - transport: VARCHAR(16)（本期固定 "streamable_http"）
/// - auth_type: VARCHAR(16)（none / bearer / api_key）
/// - auth_secret: VARCHAR(512)（加密存储的密钥密文；无认证为 NULL）
/// - enabled: BOOLEAN（默认 true）
/// - status: VARCHAR(16)（unknown / connected / failed，默认 unknown）
/// - last_error: TEXT（NULL = 无）
/// - last_synced_at: BIGINT（NULL = 未同步）
/// - created_at / updated_at / deleted_at: BIGINT
///
/// 索引：idx_agent_mcp_servers_tenant（tenant_id + enabled）
```

### shared/models/agent.rs（Entity）

```rust
/// agent_mcp_servers 表 Entity（多租户 MCP server 元数据）
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize)]
#[sea_orm(table_name = "agent_mcp_servers")]
pub struct Model {
    // entity_base_with_tenant! 宏展开：id / tenant_id / created_at / updated_at / deleted_at
    pub name: String,
    pub description: String,
    pub endpoint: String,
    pub transport: String,
    pub auth_type: String,
    pub auth_secret: Option<String>,
    pub enabled: bool,
    pub status: String,
    pub last_error: Option<String>,
    pub last_synced_at: Option<i64>,
}
// 使用 entity_base_with_tenant!("agent_mcp_servers", { ... }) 宏生成（coding-rule §4）
```

### agent/external/mcp/store.rs（高层函数，管理路径专用）

```rust
//! agent_mcp_servers 表高层读写——管理路径专用（CLI / 状态回写），
//! 不属于 LoopEngine 运行时主路径（不经过 checkpoint）。
//!
//! 落位说明（mas-review 结论）：绑定具体 Entity 的高层 store 放应用层
//! （对齐 ConversationContext 先例），shared/db 保持纯泛型 CRUD 不破红线
//! （ARCHITECTURE.md §3.2-4 / coding-rule §1）。

use crate::shared::models::agent::AgentMcpServer as AgentMcpServerModel;
use crate::shared::schema::mcp::{McpAuthType, McpServerMeta, McpServerStatus};

/// 行模型 → 元数据（auth_secret 剥离，明文不外泄）
pub fn row_to_meta(m: &AgentMcpServerModel, tenant_id: i64) -> McpServerMeta { { ... } }

/// 按租户列出 server 元数据（enabled 过滤可选；软删除过滤内置）
pub async fn list_servers(db: &DatabaseConnection, tenant_id: i64, only_enabled: bool)
    -> anyhow::Result<Vec<McpServerMeta>>;

/// 注册/更新租户 server（name + tenant 幂等：存在则更新元数据）
/// `auth_secret` 传入明文，内部加密后落库；None = 不更新密钥
pub async fn upsert_server(
    db: &DatabaseConnection,
    tenant_id: i64,
    meta: &McpServerMeta,
    auth_secret: Option<&str>,
) -> anyhow::Result<()>;

/// 软删除 server
pub async fn delete_server(db: &DatabaseConnection, tenant_id: i64, name: &str) -> anyhow::Result<()>;

/// 启用/停用 server
pub async fn set_server_enabled(db: &DatabaseConnection, tenant_id: i64, name: &str, enabled: bool)
    -> anyhow::Result<()>;

/// 装配结果回写（status / last_error / last_synced_at）
pub async fn set_server_status(
    db: &DatabaseConnection,
    tenant_id: i64,
    name: &str,
    status: McpServerStatus,
    last_error: Option<&str>,
    last_synced_at: Option<i64>,
) -> anyhow::Result<()>;

/// 读取解密后的密钥（装配注入 Authorization header 用；无认证返回 None）
pub async fn get_decrypted_secret(db: &DatabaseConnection, tenant_id: i64, name: &str)
    -> anyhow::Result<Option<String>>;

// ── 内部：密钥加密辅助 ──

/// AES-256-GCM 加密（密钥由配置注入，见设计要点 3）
fn encrypt_secret(plain: &str) -> anyhow::Result<String> { { ... } }

/// AES-256-GCM 解密
fn decrypt_secret(cipher: &str) -> anyhow::Result<String> { { ... } }
```

---

## 调用关系

```
CLI add/list/remove/enable/disable/inspect（步骤 6，cli → agent 合法方向）
    ▼
agent::external::mcp::store::{upsert, list, delete, set_enabled}（写元数据 + 密钥加密）
    ▼
agent::external::mcp::load_and_register（步骤 5，首 turn 装配）
    ▼
list_servers(only_enabled) + get_decrypted_secret → 握手 → set_server_status 回写
```

---

## 设计要点

1. **store 落位 agent 层而非 shared/db（mas-review 阻断项修复）**：初始设计将 `mcp_store` 放 `shared/db/`，违反 ARCHITECTURE.md §3.2-4 与 coding-rule §1 红线（`shared/db` 不得 import `shared::models`，§9 自检命令 `grep "use crate::shared::models" src/shared/db/` 必须无输出，selfcheck 会拦截）。经用户确认：高层业务 store 放应用层，对齐 `ConversationContext`（agent/store.rs）先例——应用层组合 entity + `shared::db` 泛型函数；`shared/db` 保持纯泛型 CRUD。CLI 依赖方向 `cli → agent` 合法，管理面仍可经 agent 层调用。
2. **管理路径与运行时主路径分离**：store 是管理写入口（CLI）；LoopEngine 运行时不写 server 表（工具执行走 `agent_tool_executions` 的 checkpoint 唯一写入口）——不触碰 coding-rule §10.1 红线。运行时只读（list_servers / get_decrypted_secret）与状态回写（set_server_status，属诊断信息，非 checkpoint 载荷）。
3. **`name` 唯一约束 `(tenant_id, name, deleted_at)`**：软删除兼容——`deleted_at` 参与唯一键避免删除后无法重建同名 server（对齐 plan 08 步骤 7 设计要点 2）。
4. **密钥加密存储（ADR-009 决策 4）**：`auth_secret` 用 AES-256-GCM 加密后落库。主密钥来源：新增配置项（`mcp-secret-key`，hex 32 字节，取自 `MCP_SECRET_KEY` 环境变量，config.example.toml 留空注释说明）。`encrypt_secret` / `decrypt_secret` 用 `aes-gcm` crate（Cargo.toml 新增，见设计要点 5）。
5. **明文只出现在两个边界**：`upsert_server` 入参（CLI stdin 输入）与 `get_decrypted_secret` 返回值（装配注入 header）。日志禁止打印明文（coding-rule §3）。
6. **新增依赖 `aes-gcm`**：`aes-gcm = "0.10"`——AES-256-GCM 是 NIST 标准 AEAD，社区成熟实现；不自行实现加密（coding-rule §8 复用优先）。
7. **迁移编号顺延为 000004**：`m20260807_000003` 已被 plan 08（agent_skills）声明占用；本计划用 `m20260807_000004_agent_mcp_servers.rs`，`migration/mod.rs` 登记在列表末尾（migration-contract §3）。
8. **契约同步**：新表 + 新迁移登记 `spec/database-contract.md` / `spec/migration-contract.md`（步骤 7 统一处理；selfcheck 自动修补确定性清单，行为描述由 `/mas-contract` 处理）。

---

## 验收

- [ ] `cargo run -- migration` 执行成功（agent_mcp_servers 建表）
- [ ] `cargo test mcp_store`：upsert/list/delete/set_enabled/set_server_status/get_decrypted_secret 用例（`test/unit/mcp_store.rs`）
- [ ] 密钥用例：加密落库非明文、解密往返一致、无认证 server 返回 None
