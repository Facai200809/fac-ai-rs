# 步骤 3：rmcp 客户端封装（Streamable HTTP）

> 文件：`Cargo.toml`、`src/agent/external/mcp/mod.rs`、`src/agent/external/mcp/client.rs`
> 依赖：[步骤 1](./01-config-and-schema.md)

---

## 目标

引入 rmcp（官方 MCP Rust SDK），封装 Streamable HTTP 客户端：建立连接、握手（initialize + initialized 通知）、带认证拉取工具清单——为步骤 4 的 `McpTool` 适配器提供底层能力。

---

## 模块结构

```
Cargo.toml                          ← 新增 rmcp 依赖

src/agent/
├── external/                       ← 新增目录（对齐 plan 08 的 external/skill 落位）
│   └── mcp/
│       ├── mod.rs                  ← 登记 + 类型重导出
│       └── client.rs               ← StreamHttpClient 封装
└── mod.rs                          ← pub mod external; 登记
```

---

## 核心定义

### Cargo.toml

```toml
# ── MCP（ADR-009 决策 3：仅 Streamable HTTP，不启用 child-process）──
rmcp = { version = "0.4", features = ["client", "transport-streamable-http-client-reqwest"] }
```

> 版本号以实际发布为准（编码时 `cargo add rmcp` 取最新）；feature 名按 rmcp 文档对齐。

### agent/external/mcp/client.rs

```rust
//! Streamable HTTP 客户端封装——握手 + 认证 + 工具拉取。
//! 基于 rmcp client 能力，屏蔽协议细节，向装配层提供最小接口。

use std::sync::Arc;

/// 单个远程工具的描述（tools/list 返回项的结构化子集）
pub struct RemoteTool {
    /// 工具名（MCP 命名空间内唯一）
    pub name: String,
    /// 工具描述
    pub description: String,
    /// 参数 JSON Schema
    pub schema: serde_json::Value,
}

/// 已建立的 MCP server 连接（多工具共享；Arc 由装配层持有）
pub struct McpConnection {
    /// server 名（诊断日志用）
    pub server_name: String,
    /// 底层 rmcp client（泛型类型由实现细节决定，此处占位）
    inner: /* rmcp::client::Client<...> */,
}

/// 与远端握手并拉取工具清单
///
/// - `endpoint`：Streamable HTTP URL
/// - `auth_header`：注入的 Authorization header 值（None = 不注入）
/// - `timeout`：整体超时（复用 tool-timeout-secs）
///
/// 成功返回（连接，工具清单）；失败返回 Err（含可读原因）
pub async fn connect_and_list_tools(
    endpoint: &str,
    auth_header: Option<&str>,
    timeout: std::time::Duration,
) -> anyhow::Result<(McpConnection, Vec<RemoteTool>)> { { ... } }

impl McpConnection {
    /// 调用远端工具
    ///
    /// 返回工具原始输出文本；`is_error` 由调用方从协议响应中提取。
    pub async fn call_tool(
        &self,
        tool_name: &str,
        args: serde_json::Value,
        timeout: std::time::Duration,
    ) -> anyhow::Result<(String, bool)> { { ... } }
}
```

---

## 调用关系

```
load_and_register（步骤 5）
    ▼
connect_and_list_tools(endpoint, auth_header, timeout)
    ├─ 构造 rmcp client + Streamable HTTP transport
    ├─ initialize（协议版本 + capabilities）
    ├─ notifications/initialized
    ├─ tools/list → Vec<RemoteTool>
    └─ 返回 (McpConnection, 工具清单)

McpTool::call（步骤 4）
    ▼
connection.call_tool(name, args, timeout)
    ├─ tools/call（JSON-RPC）
    └─ 聚合输出 → (text, is_error)
```

---

## 设计要点

1. **不引入 HTTP 栈**：rmcp 的 streamable-http feature 自带 reqwest 后端，复用项目已有 reqwest 依赖，无新增网络栈。
2. **超时保护**：握手与 `tools/call` 都受 `tool-timeout-secs` 约束（`tokio::time::timeout` 包裹）——远程 server 不可用不能挂起 loop（ADR-009 负面后果缓解）。
3. **认证注入点收敛**：`Authorization` header 只在 `connect_and_list_tools` 构造 transport 时注入一次；`auth_header` 由装配层从 `get_decrypted_secret` 拼装（`Bearer <secret>` / `ApiKey <secret>`），明文不打印（coding-rule §3）。
4. **连接 vs 会话**：一期**不跨会话复用连接**（每个 run 首 turn 独立握手），保持无状态隔离（设计文档 §5 明确不做会话复用）；`McpConnection` 生命周期 = 单次 run。
5. **rmcp 版本锁定**：2026-07-28 无状态核心 RC 未转正，按 2025-06-18 稳定版语义（initialize + tools/list + tools/call）封装；若 rmcp 最新版 API 有差异，以 SDK 实际 API 为准做薄适配，对外接口（connect_and_list_tools / call_tool）保持不变。
6. **错误可读性**：握手失败返回含 endpoint + 原因的错误（不含密钥），供 `status=failed + last_error` 回写（步骤 5）。

---

## 验收

- [ ] `cargo check` 通过（rmcp 依赖引入 + 客户端封装编译无错）
- [ ] `cargo test mcp_client`：`test/unit/mcp.rs` 中握手失败路径（错误信息含 endpoint、不含密钥）与超时路径用例（用不可达地址模拟）
- [ ] 真实握手验证：对本地起的 mock MCP server（`cargo run -- mcp add` 前的自测脚本，或 test 内嵌 mock）拉取工具清单成功
