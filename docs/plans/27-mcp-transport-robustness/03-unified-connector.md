# 步骤 3：统一连接入口 + 按 transport 分派 + 工具拉取健壮性

> 文件：`src/agent/external/mcp/client.rs`、`src/agent/external/mcp/transport/streamable_http.rs`
> 依赖：[步骤 1](./01-transport-enum-schema.md)（三态枚举）、[步骤 2](./02-probe-and-error-classification.md)（探测 + 错误分类）

---

## 目标

把 `connect_and_list_tools` 重构为「按 `transport` 存储值强制分派（Auto 才探测）」的统一连接入口；抽出 Streamable HTTP 握手；打通错误分类（返回 `McpConnectError`）；并让工具拉取（`tools/list`）具备独立超时 + 瞬时重试 + 分类，消除 agent 运行时 / gateway 测试的双份握手。

---

## 模块结构

```
src/agent/external/mcp/
├── client.rs      ← 统一入口 connect_and_list_tools + 共享 list_tools + McpConnection 构造
└── transport/
    └── streamable_http.rs   ← serve_service：rmcp StreamableHttp 握手 → RunningService（错误→McpConnectError）
```

---

## 核心定义

### client.rs（统一入口，返回 McpConnectError）

```rust
//! MCP 统一连接入口——按 transport 强制分派（Auto 探测）+ 工具拉取。

/// 与远端 MCP 握手并拉取工具清单（按 transport 分派；Auto 探测）
///
/// 成功返回 (McpConnection, Vec<RemoteTool>)；失败返回 McpConnectError（含 is_retryable/hint，不含密钥）。
pub async fn connect_and_list_tools(
    server_name: &str,
    endpoint: &str,
    transport: crate::shared::schema::mcp::McpTransport,
    auth_header: Option<&str>,
    timeout: Duration,
) -> Result<(McpConnection, Vec<RemoteTool>), McpConnectError> {
    use crate::agent::external::mcp::transport::probe::{probe_transport, McpConnectError, TransportKind};

    // 1. 解析传输形态：强制态直接用存储值；Auto 态探测
    let kind = match transport {
        McpTransport::Sse => TransportKind::Sse,
        McpTransport::StreamableHttp => TransportKind::StreamableHttp,
        McpTransport::Auto => probe_transport(endpoint, timeout).await?,
    };

    // 2. 握手（按 kind 分派）
    let service = match kind {
        TransportKind::Sse => {
            tracing::info!(server = server_name, endpoint, "transport=sse，走 legacy SSE");
            crate::agent::external::mcp::transport::sse::serve_service(endpoint, auth_header, timeout).await?
        }
        TransportKind::StreamableHttp => {
            tracing::debug!(server = server_name, endpoint, "transport=streamable_http");
            crate::agent::external::mcp::transport::streamable_http::serve_service(endpoint, auth_header, timeout).await?
        }
    };

    // 3. 拉取工具清单（内置瞬时重试，见设计要点 3）
    let tools = list_tools(server_name, endpoint, &service, timeout).await?;

    Ok((
        McpConnection { server_name: server_name.to_string(), inner: service },
        tools,
    ))
}

/// 拉取工具清单（分类 + 瞬时限次重试，针对同一 service，不重握手）
async fn list_tools(
    server_name: &str,
    endpoint: &str,
    service: &RunningService<RoleClient, ()>,
    timeout: Duration,
) -> Result<Vec<RemoteTool>, McpConnectError> { { ... } }
```

> 说明：`connect_and_list_tools` / `serve_service` / `list_tools` 均直接返回 `McpConnectError`（`McpConnectError: std::error::Error`，经 `?` 自动 `Into<anyhow::Error>`，CLI/gateway 调用点无需 `.map_err`）；装配层直接 `e.is_retryable()` 判定，错误分类经类型签名强制、不经 anyhow/downcast 间接层（评审决策 2）。

`McpConnection` 保持不变（两传输均 `().serve(...)` 产出 `RunningService<RoleClient, ()>`）：

```rust
pub struct McpConnection {
    pub server_name: String,
    inner: RunningService<RoleClient, ()>,
}
```

### transport/streamable_http.rs（现有握手逻辑迁移 + 错误映射）

```rust
//! Streamable HTTP 连接封装（initialize + tools/list + tools/call，错误→McpConnectError）。

/// 构造 rmcp Streamable HTTP transport，握手返回 RunningService
pub async fn serve_service(
    endpoint: &str,
    auth_header: Option<&str>,
    timeout: Duration,
) -> Result<RunningService<RoleClient, ()>, crate::agent::external::mcp::transport::probe::McpConnectError> {
    let mut config = StreamableHttpClientTransportConfig::with_uri(endpoint);
    if let Some(token) = auth_header {
        config = config.auth_header(token);
    }
    let transport = StreamableHttpClientTransport::from_config(config);
    tokio::time::timeout(timeout, ().serve(transport))
        .await
        .map_err(|_| McpConnectError::Timeout(format!("握手超时（{endpoint}）")))?
        .map_err(|e| classify_streamable_http_err(e, endpoint))
}
```

> `classify_streamable_http_err`：把 rmcp 底层错误映射到 `McpConnectError` 变体（405→MethodNotAllowed、401/403→Unauthorized、404→NotFound、连接重置→NetworkUnreachable、5xx→ServerError、其余→Protocol）。这是「错误贯通」的关键一环。

---

## 调用关系

```
agent assemble_server（mod.rs，meta.transport）
           │  ────────────────┐                              │
           ▼                  ▼                              ▼
  connect_and_list_tools(server_name, endpoint, transport, auth_header, timeout)
       ├─ transport==Auto → probe_transport → kind
       ├─ transport==Sse / StreamableHttp → kind（强制，不探测）
       ├─ kind → streamable_http::serve_service / sse::serve_service（均→McpConnectError）
       └─ list_tools（分类 + 瞬时重试，同一连接）→ Vec<RemoteTool>
```

---

## 设计要点

1. **按存储值强制分派（评审决策 1）**：`transport` 参数来自 `meta.transport`（步骤 5 由 `assemble_server` 传入）；`Sse`/`StreamableHttp` 直接路由不探测，`Auto` 才探测。存量 `streamable_http` 行强制走 Streamable HTTP（迁移边界见步骤 6）。
2. **签名新增 `transport` 参数**：这是「按存储值」的落地点——原来 `connect_and_list_tools` 无 transport、路径硬编码 Streamable Http（[client.rs:59-64](<../../../src/agent/external/mcp/client.rs#L59-L64>)），本步骤把分派依据显式化。
3. **工具拉取健壮性（评审补充要求）**：`list_tools` 有独立超时 + 瞬时（`is_retryable`）限次重试，且重试针对**同一 `RunningService`**（不重握手，tools/list 幂等且重握手浪费）；与握手失败分开处理——握手被 `assemble_one` 层重试（步骤 5），拉取被 `list_tools` 内部重试。
4. **错误分类直接贯通（评审决策 2）**：`connect_and_list_tools` / `serve_service` / `list_tools` 的返回类型即为 `McpConnectError`，装配层直接 `is_retryable()` 判定，无 downcast 间接层；分类语义经类型签名强制，杜绝字符串错误泄漏。
5. **两传输产出同型 service**：`serve_service` 均返回 `RunningService<RoleClient, ()>`，`McpConnection`/`RemoteTool`/`list_tools` 零改动。
6. **错误信息不含密钥**：`serve_service`/`list_tools` 抛错只拼 `endpoint` + 原因，auth_header 明文不进日志/错误串（coding-rule §3）。

---

## 验收

- [ ] `cargo check` 通过（transport 子模块登记 + 分派 + 签名变更编译无错）
- [ ] `cargo test mcp` 通过：Streamable HTTP 握手/拉取迁移后仍绿；`transport=StreamableHttp` 跳过探测（不触发 GET）、`transport=Auto` 触发探测；`list_tools` 对瞬时错误重试后成功
- [ ] gateway `test_mcp_connection` 改调 `connect_and_list_tools`（步骤 6 收口），行为不回归