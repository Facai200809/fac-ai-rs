# 步骤 5：MCP Gateway API handler 实现

> 文件：`src/gateway/handler/business/mcp.rs`（新增）、`src/gateway/handler/business/mod.rs`、`src/shared/schema/mcp.rs`
> 依赖：[步骤 1](./01-shared-infra.md)（McpApiDTO / CreateMcpRequest / McpToolListResponse + shared::auth 加密函数）

---

## 目标

在 Gateway 层新增 MCP server 管理 HTTP 接口：分页列表、单条详情、注册（连接测试 + 加密落库）、删除、启用、停用、重新握手（inspect）。
与 skill handler 同构：列表合并 `tenant_id IN (auth.tenant_id, 0)`，create / inspect 需一次性 MCP 连接测试（不保持连接），全部采用自定义 handler。

---

## 模块结构

```
src/gateway/handler/business/
├── mcp.rs                 ← 新增：MCP 管理 API（group + 7 个端点 + 连接测试辅助函数）
└── mod.rs                 ← 追加 pub mod mcp;
src/shared/schema/
└── mcp.rs                 ← 引用步骤 1 的 McpApiDTO / CreateMcpRequest / McpToolListResponse
```

---

## 核心定义

### Namespace 路由组

```rust
//! MCP 管理 handler：MCP server 的列表 / 详情 / 注册 / 删除 / 启停 / 握手检查。

use std::time::Duration;

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::gateway::handler::endpoint::{Endpoint, NoBody, NoQuery, Req};
use crate::gateway::handler::Namespace;
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::error::ApiError;
use crate::gateway::AppState;
use crate::shared::auth::{decrypt_secret, encrypt_secret};
use crate::shared::models::agent::agent_mcp_server::{self, Entity as AgentMcpServerEntity};
use crate::shared::schema::mcp::{
    CreateMcpRequest, McpApiDTO, McpToolListResponse,
};

/// MCP 资源路由组
pub fn group() -> Namespace<AppState> {
    Namespace::new("mcp", "MCP server 管理接口", "/mcp")
        .endpoint(
            Endpoint::new("/list", "GET", "分页查询 MCP server 列表", list_servers)
                as Endpoint<AppState, NoBody, NoQuery, _ /* PaginatedResult<Vec<McpApiDTO>> */, _>,
        )
        .endpoint(
            Endpoint::new("/{id}", "GET", "查询单条 MCP server 详情", get_server_detail),
        )
        .endpoint(
            Endpoint::new("/create", "POST", "注册 MCP server（连接测试 + 加密落库）", create_server),
        )
        .endpoint(
            Endpoint::new("/{id}/enable", "PUT", "启用 MCP server", enable_server),
        )
        .endpoint(
            Endpoint::new("/{id}/disable", "PUT", "停用 MCP server", disable_server),
        )
        .endpoint(
            Endpoint::new("/{id}/inspect", "GET", "重新握手并返回工具清单", inspect_server),
        )
        // delete（DELETE /{id}）见下文
}
```

### list / detail handler 签名

```rust
/// 分页查询 MCP server 列表（合并 tenant_id IN (auth.tenant_id, 0)）
async fn list_servers(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<PaginatedResult<Vec<McpApiDTO>>, ApiError> { ... }

/// 查询单条 MCP server 详情
async fn get_server_detail(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<McpApiDTO, ApiError> { ... }
```

### create handler（连接测试 + 加密落库）

```rust
/// 注册 MCP server：连接测试 → 展示工具数 → 加密密钥 → insert
async fn create_server(
    state: AppState,
    req: Req<CreateMcpRequest, NoQuery>,
) -> Result<McpApiDTO, ApiError> { ... }
```

### inspect handler（解密 → 连接测试 → 返回工具清单）

```rust
/// 重新握手并返回工具清单
async fn inspect_server(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<McpToolListResponse, ApiError> { ... }
```

### enable / disable / delete handler 签名

```rust
/// 启用 MCP server
async fn enable_server(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<McpApiDTO, ApiError> { ... }

/// 停用 MCP server
async fn disable_server(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<McpApiDTO, ApiError> { ... }

/// 删除 MCP server（软删）
async fn delete_server(
    state: AppState,
    auth: AuthUser,
    server_id: i64,
) -> Result<McpApiDTO, ApiError> { ... }
```

### MCP 连接测试辅助函数（一次性握手，不保持连接）

```rust
/// 一次性连接测试（握手 + tools/list），不保持连接
///
/// gateway 不调 agent 层 `connect_and_list_tools`（返回 McpConnection 持有 rmcp service，
/// 属运行时适配器，保留在 agent 层）。此处直接用 rmcp StreamableHttpClientTransport
/// 做测试性握手，握手 + tools/list 完成后即 drop service。
async fn test_mcp_connection(
    endpoint: &str,
    auth_secret: Option<&str>,
    timeout: Duration,
) -> anyhow::Result<Vec<McpToolInfo>> { ... }
```

> `McpToolInfo` / `McpToolListResponse` 为步骤 1 在 `shared/schema/mcp.rs` 新增的 DTO（描述单个工具 name / description / schema 与工具清单响应），供 gateway 与 OpenAPI 共享。

---

## 调用关系

```
HTTP /mcp/create (JSON: CreateMcpRequest)
  └─ create_server
       ├─ test_mcp_connection(endpoint, auth_secret, timeout)
       │     ├─ rmcp StreamableHttpClientTransport::from_config(endpoint + auth_header)
       │     ├─ ().serve(transport)        ← 握手（initialize + initialized）
       │     └─ service.peer().list_all_tools() → Vec<McpToolInfo>
       │        （完成后 drop service，不保持连接）
       ├─ 连接失败 → 422（返回可读原因，不含密钥）
       ├─ encrypt_secret(auth_secret, secret_key)   ← shared::auth（步骤 1 下沉）
       └─ insert agent_mcp_server::Entity → McpApiDTO

HTTP /mcp/{id}/inspect
  └─ inspect_server
       ├─ find_by_id → 解密 decrypt_secret(auth_secret, secret_key)
       ├─ test_mcp_connection(endpoint, decrypted, timeout) → Vec<McpToolInfo>
       └─ McpToolListResponse { server_id, tools, synced_at }

HTTP /mcp/list       → list_servers    → TenantId.is_in([tenant_id, 0]) + 软删过滤 → 分页
HTTP /mcp/{id}       → get_server_detail → find_by_id + 软删过滤
HTTP /mcp/{id}/enable  → enable_server  → set enabled=true
HTTP /mcp/{id}/disable → disable_server → set enabled=false
HTTP /mcp/{id} (DELETE)→ delete_server  → 软删 Entity（auth_secret 字段随行软删，不单独清密文）
```

---

## 设计要点

1. **全部自定义 handler**：与 skill handler 同理——list 需 `tenant_id IN (auth.tenant_id, 0)` 合并平台级 server；create / inspect 含网络连接测试。统一自定义 handler 风格，不混用声明式 View。

2. **依赖方向红线——gateway 不调 agent 层**：agent 层 `mcp/client.rs::connect_and_list_tools` 返回 `McpConnection`（持有 rmcp `RunningService`），是 agent 运行时工具适配器，保留在 agent 层。gateway 的 create / inspect 只做一次性测试性握手（不持久化连接），在 handler 内用 rmcp `StreamableHttpClientTransport` 直接实现 `test_mcp_connection`，不跨层引用。

3. **连接测试不保持连接**：`test_mcp_connection` 在握手 + `tools/list` 完成后立即 drop rmcp service（函数返回 `Vec<McpToolInfo>` 而非连接句柄）。create 仅验证可达性 + 展示工具数，inspect 仅刷新工具清单；真正的持久连接由 agent 首 turn 装配时建立。

4. **密钥加解密统一走 shared::auth**：步骤 1 将 `encrypt_secret` / `decrypt_secret` 从 `agent/external/mcp/store.rs` 下沉至 `shared::auth`，gateway 与 agent store 共用同一实现（AES-256-GCM，`base64(nonce||ciphertext)` 格式不变）。明文密钥永不跨越 DB 边界、永不写入日志。

5. **create 流程顺序**：先连接测试（失败即拒，避免落库不可达 server）→ 加密密钥 → insert。连接测试超时受 `tool-timeout-secs`（或 MCP 专用超时）约束。

6. **inspect 解密后测试**：inspect 从 DB 读取 `auth_secret` 密文 → `decrypt_secret` 还原明文 → 连接测试 → 返回最新工具清单。可同步回写 `status` / `last_synced_at`（装配状态回写），保持 DB 记录与实际可达性一致。

7. **错误信息脱敏**：连接测试失败时返回的可读错误仅含 endpoint 与原因（超时 / 握手失败 / 工具拉取失败），**不含** auth_secret 明文，对齐 `connect_and_list_tools` 的安全约定。

8. **delete 软删不清密文**：软删设置 `deleted_at`，`auth_secret` 密文随记录保留（审计追溯）；查询统一过滤 `deleted_at IS NULL`，已删记录不参与装配。

9. **`McpToolInfo` DTO 归 shared/schema**：连接测试返回的工具描述结构（name / description / schema）定义为 `shared::schema::mcp::McpToolInfo`，gateway handler 与 OpenAPI 文档共享，不引用 agent 层 `RemoteTool`（后者是运行时内部类型，非 HTTP DTO）。
