//! HTTP+SSE 向后兼容传输（HTTP with SSE Backwards Compatibility，即 legacy SSE）。
//!
//! 协议（MCP schema 2024-11-05 / HTTP+SSE transport）：
//! - GET 事件流（inbound：`event: endpoint` 指认消息端点 + `event: message` 下发 JSON-RPC）
//! - POST 消息端点（outbound：回执异步经 SSE 流返回）
//!
//! 对齐 TRAE 官方 SDK `SSEClientTransport` 的兼容语义：GET 事件流 + `endpoint` 事件 +
//! 异步 202 回执 + 会话贯通 GET/POST。实现 `rmcp::transport::Transport<RoleClient>`，
//! 不引入第二套 MCP 栈（复用 rmcp 的 `().serve` 会话层）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use eventsource_stream::EventStream;
use futures::StreamExt;
use rmcp::service::{RoleClient, RunningService, RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::Transport;
use rmcp::ServiceExt;
use reqwest::header::{
    ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue,
};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

use crate::shared::mcp::transport::probe::{classify_display_err, McpConnectError};

/// HTTP+SSE 传输错误（内部；对外映射为 `McpConnectError`）
#[derive(Debug, thiserror::Error)]
pub enum SseTransportError {
    /// 打开 GET 事件流失败（非 2xx / 非 text/event-stream / 网络错误）
    #[error("打开 SSE 事件流失败：{0}")]
    OpenStream(String),
    /// 事件流未返回 endpoint 事件
    #[error("SSE 流未返回 endpoint 事件：{0}")]
    MissingEndpoint(String),
    /// POST 消息失败（非 2xx）
    #[error("POST 消息失败：{0}")]
    Post(String),
    /// SSE 解析 / JSON-RPC 解析失败
    #[error("SSE 解析失败：{0}")]
    Parse(String),
}

impl SseTransportError {
    /// 分类内部错误 → 对外语义化错误（含 is_retryable / hint）
    fn classify(self, endpoint: &str) -> McpConnectError {
        match self {
            SseTransportError::OpenStream(m) => {
                McpConnectError::NetworkUnreachable(format!("{m}（endpoint=`{endpoint}`）"))
            }
            SseTransportError::MissingEndpoint(m) => {
                McpConnectError::Protocol(format!("{m}（endpoint=`{endpoint}`）"))
            }
            SseTransportError::Post(m) => {
                classify_display_err(&DisplayWrap(m), endpoint)
            }
            SseTransportError::Parse(m) => {
                McpConnectError::Protocol(format!("{m}（endpoint=`{endpoint}`）"))
            }
        }
    }
}

/// 把 String 包装为 Display，复用 classify_display_err 的子串分类逻辑
struct DisplayWrap(String);
impl std::fmt::Display for DisplayWrap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 建立 HTTP+SSE 会话 → RunningService（对外错误映射 `McpConnectError`）
///
/// - `auth_header`：Bearer token 值（同时作用于 GET 与 POST）
/// - `timeout`：建立会话（打开流 + 收到 endpoint 事件 + 握手）总超时
pub async fn serve_service(
    endpoint: &str,
    auth_header: Option<&str>,
    timeout: Duration,
) -> Result<RunningService<RoleClient, ()>, McpConnectError> {
    // 打开 GET 流 + 等待 endpoint 事件同样纳入 timeout（分阶段超时的「连接」段），
    // 防止远端打开事件流却不下发 endpoint 且不关闭时无限挂起。
    let transport = tokio::time::timeout(timeout, SseClientTransport::connect(endpoint, auth_header))
        .await
        .map_err(|_| McpConnectError::Timeout(format!("建立 SSE 会话超时（endpoint=`{endpoint}`）")))?
        .map_err(|e| e.classify(endpoint))?;
    tokio::time::timeout(timeout, ().serve(transport))
        .await
        .map_err(|_| McpConnectError::Timeout(format!("握手超时（endpoint=`{endpoint}`）")))?
        .map_err(|e| McpConnectError::Protocol(format!("HTTP+SSE 握手失败（endpoint=`{endpoint}`）：{e}")))
}

/// HTTP+SSE 客户端传输（实现 `rmcp::Transport<RoleClient>`）
///
/// 入站消息来自后台 reader 任务（GET 事件流解析出 `event: message` → mpsc 队列），
/// 出站消息经 POST 到 `endpoint` 事件指认的消息端点。
pub struct SseClientTransport {
    /// 入站消息队列（`event: message` 的 data 解析出的 JSON-RPC server 消息）
    inbound_rx: mpsc::Receiver<RxJsonRpcMessage<RoleClient>>,
    /// 出站投递器（POST 目标 + headers；Arc 供 send 的 'static future 克隆）
    poster: std::sync::Arc<SsePoster>,
    /// 入站队列发送端（reader 与 send 同步回执共用）
    inbound_tx: std::sync::Arc<mpsc::Sender<RxJsonRpcMessage<RoleClient>>>,
    /// 后台任务取消信号（drop / close 时终止 GET 流）
    cancel: CancellationToken,
    /// reader 任务句柄
    join_handle: Option<tokio::task::JoinHandle<()>>,
}

/// 消息端点投递器（封装 POST 目标 + headers）
struct SsePoster {
    client: reqwest::Client,
    message_url: reqwest::Url,
    headers: HeaderMap,
}

/// 与 `connect` 生命周期绑定的存活性信号。
///
/// `connect` 在 `tokio::spawn` 出 reader 之后、正常返回之前存在一段「早退/被丢弃」窗口
/// （外层超时 drop、endpoint 事件前返回 Err 等），此时 connect 不会交出 `cancel`/`join_handle`，
/// reader 若无终止信号会一直阻塞在 `ev_stream.next()` 成为孤儿任务。此信号解决该问题：
/// `AliveGuard` 随 connect future drop / 早退自动置 `alive=false` 并唤醒，reader 据此立刻退出。
#[derive(Clone)]
struct ConnectAlive {
    alive: std::sync::Arc<AtomicBool>,
    notify: std::sync::Arc<Notify>,
}

impl ConnectAlive {
    fn new() -> Self {
        Self {
            alive: std::sync::Arc::new(AtomicBool::new(true)),
            notify: std::sync::Arc::new(Notify::new()),
        }
    }

    /// 阻塞至连接已放弃（alive 被置 false 且已通知）；不忙轮询
    async fn wait_dead(&self) {
        loop {
            if !self.alive.load(Ordering::Relaxed) {
                return;
            }
            let notified = self.notify.notified();
            // 二次确认：可能在 notified() 构造与 await 之间发生置亡，避免错过通知
            if self.alive.load(Ordering::Relaxed) {
                notified.await;
            }
        }
    }
}

/// 随 `connect` future drop / 早退自动置亡并唤醒 reader；成功建连后用 `std::mem::forget` 保活
struct AliveGuard(ConnectAlive);

impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.alive.store(false, Ordering::Relaxed);
        self.0.notify.notify_waiters();
    }
}

impl SseClientTransport {
    /// 打开 GET /sse，等待 `endpoint` 事件建立消息端点与会话，注册收发闭环
    ///
    /// 同步等待首个 `event: endpoint`（解析出消息端点 URL 与之上的 sessionId），
    /// 在此之前不会返回——保证 `serve()` 发送 initialize 时消息端点已就绪。
    pub async fn connect(
        endpoint: &str,
        auth_header: Option<&str>,
    ) -> Result<Self, SseTransportError> {
        let client = reqwest::Client::new();

        let mut req = client.get(endpoint).header(ACCEPT, "text/event-stream");
        if let Some(token) = auth_header {
            req = req.header(AUTHORIZATION, token);
        }
        let resp = req.send().await.map_err(|e| {
            SseTransportError::OpenStream(format!("GET 失败：{e}"))
        })?;

        if !resp.status().is_success() {
            return Err(SseTransportError::OpenStream(format!("HTTP {}", resp.status())));
        }
        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !content_type.starts_with("text/event-stream") {
            return Err(SseTransportError::OpenStream(format!(
                "非 text/event-stream：{content_type}"
            )));
        }

        // 连接级会话 id（优先取 endpoint 事件携带，其次响应头 mcp-session-id）
        let conn_session = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        let base = reqwest::Url::parse(endpoint).map_err(|e| {
            SseTransportError::OpenStream(format!("endpoint 不是合法 URL：{e}"))
        })?;

        // ── 通道 & 后台 reader ──
        let (inbound_tx, inbound_rx) = mpsc::channel::<RxJsonRpcMessage<RoleClient>>(128);
        let (endpoint_tx, endpoint_rx) = tokio::sync::oneshot::channel::<(reqwest::Url, Option<String>)>();
        let cancel = CancellationToken::new();
        let reader_cancel = cancel.clone();
        let inbound_tx_reader = inbound_tx.clone();

        // 连接级存活性信号（解决超时/drop 在 endpoint 事件前退出后 reader 成为孤儿）
        let alive = ConnectAlive::new();
        let alive_reader = alive.clone();
        let guard = AliveGuard(alive); // guard 随 connect drop 自动置亡

        let body = resp.bytes_stream();
        let mut ev_stream: EventStream<_> = EventStream::new(body);

        let reader = tokio::spawn(async move {
            let mut endpoint_tx = Some(endpoint_tx);
            let mut posted = false;
            loop {
                // 提前取下一个事件：stream 结束时 next() 返回 None，
                // 必须在其模式匹配内 break（不能用 `Some(item) = next()` + else——
                // 否则 None 使分支禁用，而 cancel/wait_dead 恒 pending，select! 永不触发 else 而卡死）
                let next = ev_stream.next();
                tokio::select! {
                    biased; // 优先检查终止信号
                    _ = alive_reader.wait_dead() => {
                        break; // connect 已被丢弃，立刻退出
                    }
                    _ = reader_cancel.cancelled() => {
                        break; // 上层 cancel，立刻退出
                    }
                    result = next => {
                        let Some(item) = result else {
                            break; // 流结束
                        };
                        match item {
                            Ok(ev) => match ev.event.as_str() {
                                "endpoint" => {
                                    if !posted {
                                        posted = true;
                                        let raw = ev.data.trim();
                                        match base.join(raw) {
                                            Ok(url) => {
                                                let session = url
                                                    .query_pairs()
                                                    .find(|(k, _)| k == "sessionId")
                                                    .map(|(_, v)| v.into_owned())
                                                    .or_else(|| conn_session.clone());
                                                if let Some(tx) = endpoint_tx.take() {
                                                    let _ = tx.send((url, session));
                                                }
                                            }
                                            Err(e) => {
                                                tracing::debug!(endpoint = raw, error = %e, "endpoint 事件 URL 解析失败");
                                                if let Some(tx) = endpoint_tx.take() {
                                                    let _ = tx.send((
                                                        reqwest::Url::parse(raw).unwrap_or(base.clone()),
                                                        conn_session.clone(),
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                }
                                "message" => match serde_json::from_str::<RxJsonRpcMessage<RoleClient>>(&ev.data) {
                                    Ok(msg) => {
                                        if inbound_tx_reader.send(msg).await.is_err() {
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        tracing::debug!(error = %e, "SSE message 事件 JSON-RPC 解析失败，跳过");
                                    }
                                },
                                _ => {}
                            },
                            Err(e) => {
                                tracing::debug!(error = %e, "SSE 流错误，终止 reader");
                                break;
                            }
                        }
                    }
                }
            }
        });

        // 等待首个 endpoint 事件（流关闭而未收到 → MissingEndpoint）
        let (message_url, session_id) =
            endpoint_rx.await.map_err(|_| SseTransportError::MissingEndpoint(endpoint.to_string()))?;

        // 组装出站 headers：认证 + 连接级会话 id
        let mut headers = HeaderMap::new();
        if let Some(token) = auth_header {
            if let Ok(v) = HeaderValue::from_str(token) {
                headers.insert(AUTHORIZATION, v);
            }
        }
        if let Some(session) = &session_id {
            if let Ok(v) = HeaderValue::from_str(session) {
                headers.insert("mcp-session-id", v);
            }
        }

        // 连接成功！放弃 guard 不触发 drop，reader 继续存活；存活由 SseClientTransport 管理
        std::mem::forget(guard);

        Ok(SseClientTransport {
            inbound_rx,
            poster: std::sync::Arc::new(SsePoster {
                client,
                message_url,
                headers,
            }),
            inbound_tx: std::sync::Arc::new(inbound_tx),
            cancel,
            join_handle: Some(reader),
        })
    }
}

impl Transport<RoleClient> for SseClientTransport {
    type Error = SseTransportError;

    /// outbound：序列化 JSON-RPC → POST 消息端点；2xx 内 OK，非 2xx → Post
    ///
    /// 回执约定：规范为 202 Accepted（空体），响应经 SSE 流异步返回；
    /// 若实现同步返回 JSON-RPC，同样优先注入入站队列，保证两种形态都兼容。
    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send + 'static {
        let poster = self.poster.clone();
        let inbound_tx = self.inbound_tx.clone();
        async move {
            let body = serde_json::to_string(&item)
                .map_err(|e| SseTransportError::Post(format!("序列化失败：{e}")))?;

            let resp = poster
                .client
                .post(poster.message_url.clone())
                .headers(poster.headers.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(body)
                .send()
                .await
                .map_err(|e| SseTransportError::Post(format!("POST 失败：{e}")))?;

            if !resp.status().is_success() {
                return Err(SseTransportError::Post(format!("HTTP {}", resp.status())));
            }

            // 兼容同步回执：POST 响应体若为合法 JSON-RPC，注入入站（202 空体则跳过）
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| SseTransportError::Post(format!("读响应体失败：{e}")))?;
            if !bytes.is_empty() {
                if let Ok(msg) = serde_json::from_slice::<RxJsonRpcMessage<RoleClient>>(&bytes) {
                    let _ = inbound_tx.send(msg).await;
                }
            }
            Ok(())
        }
    }

    /// inbound：后台 reader 从 SSE 流解析出的 server 消息队列取消息
    fn receive(
        &mut self,
    ) -> impl std::future::Future<Output = Option<RxJsonRpcMessage<RoleClient>>> + Send {
        async move { self.inbound_rx.recv().await }
    }

    /// 关闭传输（cancel 终止 GET 流，join reader）
    fn close(&mut self) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send {
        async move {
            if let Some(handle) = self.join_handle.take() {
                self.cancel.cancel();
                let _ = handle.await;
            }
            Ok(())
        }
    }
}