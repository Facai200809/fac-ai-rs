//! MCP 端点探测 + 传输错误分类（ADR-041 Phase 0）。
//!
//! `probe_transport` 用一次轻量 GET（`Accept: text/event-stream`）判别端点传输形态；
//! `McpConnectError` 把原始网络 / HTTP / 协议错误归类为带语义、带修复建议、带「是否可重试」标志的可读错误。
//! 二者共同支撑「Auto 探测分派」与连接层「退避重试」。

use std::time::Duration;

use futures::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::StatusCode;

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
    /// True：NetworkUnreachable、Timeout、ServerError
    /// False：MethodNotAllowed、NotFound、Unauthorized、Protocol
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            McpConnectError::NetworkUnreachable(_)
                | McpConnectError::Timeout(_)
                | McpConnectError::ServerError(_)
        )
    }

    /// 生成可读的修复建议（hint），供报错展示指引用户
    pub fn hint(&self) -> &'static str {
        match self {
            McpConnectError::MethodNotAllowed(_) => {
                "端点可能仅接受 GET，疑似 legacy SSE 服务，请尝试 --transport sse"
            }
            McpConnectError::NotFound(_) => "端点不存在，请核对 URL",
            McpConnectError::Unauthorized(_) => "认证失败，请检查 Bearer token / API key",
            McpConnectError::Timeout(_) => "连接超时，可能为网络问题或服务端响应缓慢，可稍后重试",
            McpConnectError::NetworkUnreachable(_) => "网络不可达，请检查地址、端口与网络连通性",
            McpConnectError::ServerError(_) => "服务端暂不可用，可稍后重试",
            McpConnectError::Protocol(_) => "协议错误，确认使用 --transport sse 或 --transport streamable_http",
        }
    }

    /// 拼接端点到错误信息（统一文案入口，避免各调用点散落）
    pub fn with_endpoint(self, endpoint: &str) -> Self {
        let msg = format!("（endpoint=`{endpoint}`）");
        match self {
            McpConnectError::NetworkUnreachable(m) => McpConnectError::NetworkUnreachable(format!("{m}{msg}")),
            McpConnectError::MethodNotAllowed(m) => McpConnectError::MethodNotAllowed(format!("{m}{msg}")),
            McpConnectError::NotFound(m) => McpConnectError::NotFound(format!("{m}{msg}")),
            McpConnectError::Unauthorized(m) => McpConnectError::Unauthorized(format!("{m}{msg}")),
            McpConnectError::Timeout(m) => McpConnectError::Timeout(format!("{m}{msg}")),
            McpConnectError::ServerError(m) => McpConnectError::ServerError(format!("{m}{msg}")),
            McpConnectError::Protocol(m) => McpConnectError::Protocol(format!("{m}{msg}")),
        }
    }
}

/// 探测端点传输形态（仅 Auto 态调用；强制态跳过）
///
/// 判定规则：
/// - 网络层失败（连接被拒 / DNS / 超时 / 连接重置）→ NetworkUnreachable / Timeout
/// - 200 + `text/event-stream`，且首个 SSE 事件含 `event: endpoint` → Sse
/// - 200 + `text/event-stream`，但首个事件无 endpoint → StreamableHttp（误判回退）
/// - 405（GET 不被允许）→ StreamableHttp（POST-only）
/// - 200/202/400 等非 SSE → StreamableHttp
/// - 401 / 403 → Unauthorized；5xx → ServerError；404 → NotFound
#[tracing::instrument(skip_all)]
pub async fn probe_transport(
    endpoint: &str,
    timeout: Duration,
) -> Result<TransportKind, McpConnectError> {
    let client = reqwest::Client::new();

    let resp = tokio::time::timeout(timeout, client.get(endpoint).header(ACCEPT, "text/event-stream").send())
        .await
        .map_err(|_| McpConnectError::Timeout(format!("端点探测超时（endpoint=`{endpoint}`）")))?
        .map_err(|e| classify_reqwest_err(e, endpoint))?;

    let status = resp.status();

    // 确定性 HTTP 状态码优先分类
    if status == StatusCode::METHOD_NOT_ALLOWED {
        return Ok(TransportKind::StreamableHttp); // GET 不被允许 → POST-only
    }
    if status == StatusCode::NOT_FOUND {
        return Err(McpConnectError::NotFound(endpoint.to_string()));
    }
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(McpConnectError::Unauthorized(format!(
            "HTTP {status}（endpoint=`{endpoint}`）"
        )));
    }
    if status.is_server_error() {
        return Err(McpConnectError::ServerError(format!(
            "HTTP {status}（endpoint=`{endpoint}`）"
        )));
    }
    if !status.is_success() {
        // 400 等其他状态：无法判定传输形态，回退 Streamable HTTP
        return Ok(TransportKind::StreamableHttp);
    }

    // 成功响应：依 Content-Type 判断
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !content_type.starts_with("text/event-stream") {
        return Ok(TransportKind::StreamableHttp);
    }

    // 疑似 SSE：读取首个事件确认是否含 `event: endpoint`
    let body = resp.bytes_stream();
    let mut ev_stream = eventsource_stream::EventStream::new(body);
    let first = tokio::time::timeout(timeout, ev_stream.next())
        .await
        .map_err(|_| McpConnectError::Timeout(format!("端点探测读取超时（endpoint=`{endpoint}`）")))?;

    match first {
        Some(Ok(ev)) if ev.event == "endpoint" => Ok(TransportKind::Sse),
        _ => Ok(TransportKind::StreamableHttp),
    }
}

/// 把 reqwest 网络错误归类为 `McpConnectError`（探测 / 打开流阶段用）
pub(crate) fn classify_reqwest_err(e: reqwest::Error, endpoint: &str) -> McpConnectError {
    if e.is_timeout() || e.is_connect() {
        if e.is_timeout() {
            McpConnectError::Timeout(format!("连接超时（endpoint=`{endpoint}`）：{e}"))
        } else {
            McpConnectError::NetworkUnreachable(format!("连接失败（endpoint=`{endpoint}`）：{e}"))
        }
    } else {
        McpConnectError::NetworkUnreachable(format!("网络错误（endpoint=`{endpoint}`）：{e}"))
    }
}

/// 依据错误字符串启发式分类底层传输错误（握手 / 工具拉取阶段）
///
/// 用于把 rmcp 等底层的 Display 文案归类为带语义的 `McpConnectError` 变体；
/// 仅依赖 `e.to_string()`，不依赖内部错误类型细节（避免与 rmcp 版本耦合）。
pub(crate) fn classify_display_err<E: std::fmt::Display>(e: &E, endpoint: &str) -> McpConnectError {
    let msg = e.to_string();
    let lower = msg.to_ascii_lowercase();

    if lower.contains("401") || lower.contains("403") || lower.contains("unauthor") || lower.contains("forbidden") {
        return McpConnectError::Unauthorized(format!("{msg}（endpoint=`{endpoint}`）"));
    }
    if lower.contains("404") || lower.contains("not found") {
        return McpConnectError::NotFound(format!("{msg}（endpoint=`{endpoint}`）"));
    }
    if lower.contains("405") || lower.contains("method not allowed") {
        return McpConnectError::MethodNotAllowed(format!("{msg}（endpoint=`{endpoint}`）"));
    }
    if lower.contains("timed out") || lower.contains("timeout") {
        return McpConnectError::Timeout(format!("{msg}（endpoint=`{endpoint}`）"));
    }
    if lower.contains("500") || lower.contains("502") || lower.contains("503") || lower.contains("504")
        || lower.contains("server error") || lower.contains("service unavailable")
    {
        return McpConnectError::ServerError(format!("{msg}（endpoint=`{endpoint}`）"));
    }
    if lower.contains("connection refused") || lower.contains("connection reset")
        || lower.contains("connection closed") || lower.contains("dns")
    {
        return McpConnectError::NetworkUnreachable(format!("{msg}（endpoint=`{endpoint}`）"));
    }
    McpConnectError::Protocol(format!("{msg}（endpoint=`{endpoint}`）"))
}