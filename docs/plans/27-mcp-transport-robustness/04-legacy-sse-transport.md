# 步骤 4：HTTP+SSE 向后兼容传输（legacy SSE，Phase 1）

> 文件：`src/agent/external/mcp/transport/sse.rs`
> 依赖：[步骤 1](./01-transport-enum-schema.md)（枚举）、[步骤 3](./03-unified-connector.md)（分派入口 + serve_service 签名）

---

## 目标

实现 **HTTP with SSE Backwards Compatibility**（HTTP+SSE 向后兼容，即 legacy SSE）客户端传输，补齐 `serve_service(endpoint, auth_header, timeout) -> Result<RunningService<RoleClient, ()>, McpConnectError>` 分支——对齐 TRAE 用官方 SDK `SSEClientTransport` 覆盖 legacy SSE 的兼容面，使 `/sse` 类 GET-only 服务可握手、拉取、调用工具，且协议细节（endpoint 事件、session、异步回执、重连）全部落地。

---

## 模块结构

```
src/agent/external/mcp/transport/
├── sse.rs   ← SseClientTransport（实现 rmcp Transport<RoleClient>）+ serve_service
```

---

## 核心定义

### transport/sse.rs

```rust
//! HTTP+SSE 向后兼容传输（HTTP with SSE Backwards Compatibility）。
//! 协议（MCP schema 2024-11-05 / HTTP+SSE transport）：
//!   GET 事件流（inbound，`event: endpoint` + `event: message`）
//!   + POST 消息端点（outbound，回执异步经 SSE 流返回）
//! 对齐 TRAE 官方 SDK `SSEClientTransport` 的兼容语义。

use rmcp::transport::Transport;
use rmcp::service::{RoleClient, RxJsonRpcMessage, TxJsonRpcMessage};
use crate::agent::external::mcp::transport::probe::McpConnectError;

/// HTTP+SSE 传输错误（内部；对外映射为 McpConnectError）
#[derive(Debug, thiserror::Error)]
pub enum SseTransportError {
    #[error("打开 SSE 事件流失败：{0}")]
    OpenStream(String),
    #[error("SSE 流未返回 endpoint 事件：{0}")]
    MissingEndpoint(String),
    #[error("POST 消息失败：{0}")]
    Post(String),
    #[error("SSE 解析失败：{0}")]
    Parse(String),
}

/// 建立 HTTP+SSE 会话 → RunningService（对外错误映射 McpConnectError）
pub async fn serve_service(
    endpoint: &str,
    auth_header: Option<&str>,
    timeout: Duration,
) -> Result<RunningService<RoleClient, ()>, McpConnectError> {
    let transport = SseClientTransport::connect(endpoint, auth_header)
        .await
        .map_err(|e| classify_sse_err(e, endpoint))?; // SseTransportError → McpConnectError
    tokio::time::timeout(timeout, ().serve(transport))
        .await
        .map_err(|_| McpConnectError::Timeout(format!("握手超时（{endpoint}）")))?
        .map_err(|e| McpConnectError::Protocol(format!("HTTP+SSE 握手失败（{endpoint}）：{e}")))
}

/// HTTP+SSE 客户端传输（实现 rmcp Transport<RoleClient>）
pub struct SseClientTransport {
    /// 入站流（`event: message` 的 data 解析出的 JSON-RPC server 消息 → mpsc）
    inbound_rx: tokio::sync::mpsc::Receiver<RxJsonRpcMessage<RoleClient>>,
    /// 出站 send（POST 到消息端点）
    poster: SsePoster,
    /// 会话标识（endpoint 事件下发；None = 无会话服务）
    session_id: Option<String>,
    /// 后台任务取消信号（drop 时终止 GET 流）
    cancel: tokio_util::sync::CancellationToken,
}

/// 消息端点投递器（封装 POST 目标 + headers）
struct SsePoster {
    client: reqwest::Client,
    message_url: reqwest::Url,
    headers: reqwest::header::HeaderMap,
}

impl SseClientTransport {
    /// 打开 GET /sse，解析 endpoint 事件与会话，注册收发闭环
    pub async fn connect(
        endpoint: &str,
        auth_header: Option<&str>,
    ) -> Result<Self, SseTransportError> { { ... } }
}

impl Transport<RoleClient> for SseClientTransport {
    type Error = SseTransportError;

    /// outbound：序列化 JSON-RPC → POST 消息端点；2xx 内 OK，非 2xx → Post
    fn send(&mut self, item: TxJsonRpcMessage<RoleClient>)
        -> impl Future<Output = Result<(), Self::Error>> + Send + 'static { { ... } }

    /// inbound：SSE 流解析出的 server 消息队列取消息
    fn receive(&mut self) -> impl Future<Output = Option<RxJsonRpcMessage<RoleClient>>> + Send { { ... } }

    /// 关闭传输（cancel 终止 GET 流）
    fn close(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send { { ... } }
}
```

---

## 收发闭环（伪代码级，对齐 HTTP+SSE 传输规范）

```
SseClientTransport::connect(endpoint, auth_header)
  1. GET endpoint（Accept: text/event-stream；Authorization 注入 auth_header）
  2. 校验响应 200 + Content-Type 前缀 text/event-stream，否则 OpenStream
  3. 解析 SSE 流（eventsource-stream，复用/提升直接依赖）：
     - 注释行（":" 开头）         → 跳过（心跳）
     - event: endpoint            → data 为消息端点（相对/绝对 URL + 可选 session）
        · 相对路径 → 用 reqwest::Url::join 基于 base 解析为绝对 URL
        · 提取 session_id（查询参数 sessionId 或 mcp-session-id header）记入 self
     - event: message             → data 为 JSON-RPC 消息（`\n` 拼接多行 data）→ inbound_tx.send
  4. spawn 后台 reader 任务（SSE 解析 → inbound_tx），受 cancel 控制
  5. 返回 SseClientTransport { inbound_rx, poster(消息端点), session_id, cancel }

send(item)
  1. serde_json 序列化 TxJsonRpcMessage → String
  2. POST message_url（Content-Type: application/json；Authorization + 会话参数）
  3. 回执约定：规范为 202 Accepted（空体）——响应经 SSE 流异步返回；
     若实现同步返回 JSON-RPC，同样入 inbound 队列，保证两种形态都兼容
  4. 2xx → Ok；非 2xx → SseTransportError::Post（含状态码）

receive() = inbound_rx.recv().await

close() = cancel.cancel() 终止 reader（同会话不复用，连接随 RunningService 生命周期）
```

### SSE 事件解析（关键结构）

```
事件帧示例
event: endpoint\ndata: /messages?sessionId=abc123\n\n   → 记 endpoint + session
event: message\ndata: {"jsonrpc":"2.0",...}\n\n              → 入队 JSON-RPC server 消息
: heartbeat\n\n                                           → 跳过
```

---

## 调用关系

```
connect_and_list_tools（步骤 3）
    └─ transport == Sse → sse::serve_service(endpoint, auth_header, timeout)
            ├─ SseClientTransport::connect → GET /sse + 解析（错误→McpConnectError）
            ├─ ().serve(transport) → RunningService<RoleClient, ()>
            └─ 返回 service（上层 list_tools / call_tool 复用，签名统一）
```

---

## 设计要点

1. **对标 TRAE 的 `SSEClientTransport` 语义（评审回填）**：TRAE 用官方 TypeScript SDK 的 `SSEClientTransport` 覆盖 legacy SSE 是其兼容性好的根因；本步骤在 rmcp 上复刻同一协议面——GET 事件流 + `endpoint` 事件指认消息端点 + 异步回执，不引入第二套 MCP 栈（ADR-041 理由 3）。
2. **`endpoint` 事件的 URL 必须做相对/绝对解析**：SSE `event: endpoint` 的 data 常是相对路径（如 `/messages?sessionId=x`），需 `Url::join(base)` 解析为绝对 URL 才能 POST；这是 TRAE SDK 内置处理、也是最常见的自研遗漏点。
3. **POST 回执按「异步 202 + SSE 返回」为主、兼容同步返回**：HTTP+SSE 规范里 POST 响应是 `202 Accepted`（空体），实际 JSON-RPC 响应经 SSE 流异步下发；部分实现同步返回，二者都入 inbound 队列即可统一，避免只按同步回执解析而漏掉主流实现。
4. **session 贯通 GET + POST**：`session_id` 从 endpoint 事件提取（查询参数或 `mcp-session-id` header），POST 时回带，否则带会话服务会拒绝关联；`auth_header` 同时作用于 GET 与 POST（ADR-009 安全策略）。
5. **`SseTransportError` 内部分类、`classify_sse_err` 映射 `McpConnectError`**：OpenStream/连接重置 → NetworkUnreachable、非 2xx POST → MethodNotAllowed/ServerError、MissingEndpoint → Protocol、Parse → Protocol（评审决策 2 贯通到 SSE 分支）。
6. **复用 `eventsource-stream` / `sse-stream`（复用决策树记录）**：两者已在 Cargo.lock（rmcp 传递依赖），提升为直接依赖用于 SSE 解析；`eventsource-stream` 原生覆盖 GET + Last-Event-ID 重连语义，契合 HTTP+SSE。
7. **drop 时取消后台任务**：GET 事件流是长连，`CancellationToken` 保证 `close()`/drop 取消 reader，避免连接泄漏（沿用 ADR-009「不跨会话复用」）。
8. **request-id 相关性在 rmcp 上层**：`TxJsonRpcMessage`/`RxJsonRpcMessage` 已含 request id，本传输只搬运 POST 发送 + SSE 接收入统一会话层，不自行匹配。
9. **断线重连留 Phase 2**：`eventsource-stream` 的 Last-Event-ID 重连为增强项，第一版一次性流 + 装配层重试兜底（步骤 5），不改本步主路径。

---

## 验收

- [ ] `cargo check` 通过（SSE 传输 + Transport trait 实现编译无错）
- [ ] `cargo test mcp_sse` 通过（集成测试：本地 mock legacy SSE server → GET 下发 endpoint（相对路径）/message 事件 + POST 回执 202 异步返回 initialize/tools-list → `connect_and_list_tools(transport=Sse)` 拉到工具清单）
- [ ] 事件解析单测：`event: endpoint` 相对路径 join、多行 data 拼接、注释行/心跳跳过、`event: message` 入队
- [ ] 真实服务：`cargo run -- mcp add http://36.137.45.225:23301/class-portrait-mcp/sse --name xxx --transport sse` 握手成功并打印工具清单