# 步骤 2：端点探测 + 错误分类（Phase 0）

> 文件：`src/agent/external/mcp/transport/mod.rs`、`src/agent/external/mcp/transport/probe.rs`
> 依赖：[步骤 1](./01-transport-enum-schema.md)（McpTransport 枚举作为探测结果映射目标）

---

## 目标

实现握手前的端点探测与传输错误分类：`probe_transport` 用一次轻量 `GET`（`Accept: text/event-stream`）判别端点传输形态；`McpConnectError` 把原始网络/HTTP/协议错误归类为带语义、带修复建议、带「是否可重试」标志的可读错误（Phase 0）。探测与错误分类共同支撑「Auto 探测分派」与「退避重试」。

---

## 模块结构

```
src/agent/external/mcp/transport/
├── mod.rs      ← 登记 pub mod probe; 重导出 TransportKind / McpConnectError
└── probe.rs    ← 探测逻辑 + 错误分类枚举
```

---

## 核心定义

### transport/probe.rs

```rust
//! MCP 端点探测 + 传输错误分类（ADR-041 Phase 0）。

/// 端点探测结果（Auto 态分派依据；强制态不探测）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    /// Streamable HTTP（POST 驱动）
    StreamableHttp,
    /// legacy SSE（GET 事件流 + POST 消息端点）
    Sse,
}

/// 传输连接错误分类（替换裸透传 rmcp 内部类型串）
#[derive(Debug, thiserror::Error)]
pub enum McpConnectError {
    /// 无法建立连接 / DNS 解析失败 / 连接被拒 / 连接重置
    #[error("网络不可达：{0}")]
    NetworkUnreachable(String),
    /// 端点 GET 被拒且 POST 405（疑似 legacy SSE，仅接受 GET）
    #[error("端点仅接受 GET（疑似 legacy SSE）：{0}")]
    MethodNotAllowed(String),
    /// 404 端点不存在
    #[error("端点不存在（404）：{0}")]
    NotFound(String),
    /// 401 / 403 认证失败
    #[error("认证失败（401/403）：{0}")]
    Unauthorized(String),
    /// 超时（握手 / 工具拉取各自分层）
    #[error("握手超时：{0}")]
    Timeout(String),
    /// 服务端 5xx / 瞬时不可用
    #[error("服务端暂不可用（5xx）：{0}")]
    ServerError(String),
    /// 其他协议 / JSON-RPC / 解析错误
    #[error("协议错误：{0}")]
    Protocol(String),
}

impl McpConnectError {
    /// 是否可安全重试（瞬时错误）；确定性错误不可重试
    ///
    /// True：NetworkUnreachable（连接重置/超时）、Timeout、ServerError
    /// False：MethodNotAllowed、NotFound、Unauthorized、Protocol
    pub fn is_retryable(&self) -> bool { { ... } }

    /// 生成可读的修复建议（hint），如 405 →「端点可能仅接受 GET，尝试 --transport sse」
    pub fn hint(&self) -> &'static str { { ... } }
}

/// 探测端点传输形态（仅 Auto 态调用；强制态跳过）
pub async fn probe_transport(
    endpoint: &str,
    timeout: Duration,
) -> Result<TransportKind, McpConnectError> { { ... } }
```

`probe_transport` 判定规则（伪代码级）：

```
GET endpoint（Accept: text/event-stream，timeout 约束）
├─ 网络层失败（连接被拒/DNS/超时/连接重置）  → NetworkUnreachable / Timeout
├─ 200 + Content-Type 前缀 text/event-stream
│    └─ 且首个 SSE 事件含 event: endpoint → Sse（见设计要点 3）
│    └─ 否则（无 endpoint 事件）             → StreamableHttp（误判回退）
├─ 405（GET 不被允许）                      → StreamableHttp（POST-only）
├─ 200/202/400 等非 SSE                     → StreamableHttp
├─ 401 / 403                                → Unauthorized
├─ 5xx                                      → ServerError
└─ 404                                      → NotFound
```

---

## 调用关系

```
connect_and_list_tools（步骤 3，仅 transport == Auto 时）
    ▼
probe_transport(endpoint, timeout)
    ├─ TransportKind::Sse            → sse::serve_service（步骤 4）
    ├─ TransportKind::StreamableHttp → streamable_http::serve_service（步骤 3）
    └─ Err(McpConnectError)          → 拼 hint 提升可读性 → is_retryable 供装配层退避（步骤 5）
```

---

## 设计要点

1. **GET 探测是 Auto 态唯一分流依据**：URL 无法自证传输形态；legacy SSE 的 GET 返回 `text/event-stream` + `event: endpoint`，Streamable HTTP 的 GET 通常 405/400。一次 GET 区分两者（ADR-041 决策 2）。
2. **`is_retryable` 是退避重试的判定入口（评审决策 2）**：瞬时类（NetworkUnreachable / Timeout / ServerError）可重试，确定性类（MethodNotAllowed / NotFound / Unauthorized / Protocol）不可重试——装配层据此决定退避或立即失败。
3. **`text/event-stream` 需叠加 `event: endpoint` 才判 Sse（评审建议采纳）**：Streamable HTTP 服务可能实现 GET 的 SSE 兼容回退，仅凭 Content-Type 会误路由；叠加「首事件含 endpoint」才认定 legacy SSE，否则回退 Streamable HTTP。
4. **探测用项目已有 reqwest**：`reqwest 0.13`（Cargo.toml 已声明），不再新增 HTTP 栈；核对 `Accept` 头即可。
5. **只读探测、无副作用**：探测仅 GET，不 POST initialize、不建会话，失败不影响 server 状态（由装配层决定是否回写）。
6. **探测失败兜底 StreamableHttp**：探测既非 100% 可靠，`probe_transport` 对无法判定的响应回退 StreamableHttp（确定性配置 `--transport` 可完全绕过探测，步骤 6 落地）。

---

## 验收

- [ ] `cargo check` 通过
- [ ] `cargo test mcp_probe` 通过：`probe_transport` 分类（text/event-stream+endpoint → Sse；text/event-stream 无 endpoint → StreamableHttp；405 → StreamableHttp；404 → NotFound；连接被拒 → NetworkUnreachable；5xx → ServerError）；`McpConnectError::is_retryable()`（瞬时 True / 确定性 False）；`hint()` 各变体非空可读