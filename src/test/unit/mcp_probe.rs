//! MCP 端点探测 + 错误分类单元测试（计划 27 步骤 2，ADR-041）。
//!
//! - `McpConnectError::is_retryable()`：瞬时（NetworkUnreachable / Timeout / ServerError）为 True，
//!   确定性（MethodNotAllowed / NotFound / Unauthorized / Protocol）为 False——退避重试的判定锚点。
//! - `hint()`：各变体修复建议非空可读。
//! - `classify_display_err`：按子串把底层错误文案归类。
//! - `probe_transport`：进程内 axum mock 端点验证各状态码/Content-Type 的探测分派（无需外网）。

use std::time::Duration;

use axum::body::Body;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::Router;

use crate::shared::mcp::transport::probe::{
    classify_display_err, probe_transport, McpConnectError, TransportKind,
};

// ── mock 服务器工具 ────────────────────────────────────────────

/// 绑定随机回环端口，serve 给定 router，返回 base URL 与任务句柄
async fn spawn_server(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("绑定测试端口失败");
    let addr = listener.local_addr().expect("获取监听地址失败");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}/mcp"), handle)
}

/// 构造固定状态码 / Content-Type / 体的响应
fn simple_response(status: StatusCode, content_type: &str, body: &'static str) -> Response {
    Response::builder()
        .status(status)
        .header("content-type", content_type)
        .header("content-length", body.len())
        .body(Body::from(body))
        .expect("构造测试响应失败")
}

/// 构造 SSE 流式响应（逐帧发送 `event:<type>\\ndata:<payload>\\n\\n`）
fn sse_response(frames: Vec<String>) -> Response {
    let stream = tokio_stream::iter(frames.into_iter().map(|f| {
        Ok::<axum::body::Bytes, std::io::Error>(axum::body::Bytes::from(f))
    }));
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(stream))
        .expect("构造 SSE 测试响应失败")
}

// ── McpConnectError::is_retryable（瞬时 / 确定性分类）──────────

#[test]
fn is_retryable_瞬时错误为true() {
    for e in [
        McpConnectError::NetworkUnreachable("x".into()),
        McpConnectError::Timeout("x".into()),
        McpConnectError::ServerError("x".into()),
    ] {
        assert!(e.is_retryable(), "瞬时错误应可重试：{e}");
    }
}

#[test]
fn is_retryable_确定性错误为false() {
    for e in [
        McpConnectError::MethodNotAllowed("x".into()),
        McpConnectError::NotFound("x".into()),
        McpConnectError::Unauthorized("x".into()),
        McpConnectError::Protocol("x".into()),
    ] {
        assert!(!e.is_retryable(), "确定性错误不可重试：{e}");
    }
}

#[test]
fn hint_各变体非空可读() {
    for e in [
        McpConnectError::NetworkUnreachable("x".into()),
        McpConnectError::MethodNotAllowed("x".into()),
        McpConnectError::NotFound("x".into()),
        McpConnectError::Unauthorized("x".into()),
        McpConnectError::Timeout("x".into()),
        McpConnectError::ServerError("x".into()),
        McpConnectError::Protocol("x".into()),
    ] {
        let hint = e.hint();
        assert!(!hint.is_empty(), "hint 不应为空：{e}");
    }
}

#[test]
fn with_endpoint_拼接端点文案() {
    let e = McpConnectError::NotFound("".into()).with_endpoint("http://x/mcp");
    assert!(
        matches!(e, McpConnectError::NotFound(m) if m.contains("http://x/mcp")),
        "with_endpoint 应把端点拼进错误信息"
    );
}

// ── classify_display_err（底层错误文案 → 语义分类）────────────

#[test]
fn classify_display_err_识别各类子串() {
    let ep = "http://x/mcp";
    assert!(matches!(
        classify_display_err(&"405 Method Not Allowed", ep),
        McpConnectError::MethodNotAllowed(_)
    ));
    assert!(matches!(
        classify_display_err(&"HTTP 401 Unauthorized", ep),
        McpConnectError::Unauthorized(_)
    ));
    assert!(matches!(
        classify_display_err(&"404 not found", ep),
        McpConnectError::NotFound(_)
    ));
    assert!(matches!(
        classify_display_err(&"request timed out", ep),
        McpConnectError::Timeout(_)
    ));
    assert!(matches!(
        classify_display_err(&"connect: Connection refused", ep),
        McpConnectError::NetworkUnreachable(_)
    ));
    assert!(matches!(
        classify_display_err(&"503 Service Unavailable", ep),
        McpConnectError::ServerError(_)
    ));
    assert!(matches!(
        classify_display_err(&"something weird", ep),
        McpConnectError::Protocol(_)
    ));
}

// ── probe_transport 分派（进程内 mock 端点）───────────────────

#[tokio::test]
async fn 探测_405_get被拒_判定streamable_http() {
    let (url, h) = spawn_server(
        Router::new().route("/mcp", get(|| async {
            simple_response(StatusCode::METHOD_NOT_ALLOWED, "text/plain", "")
        })),
    )
    .await;
    let kind = probe_transport(&url, Duration::from_secs(5))
        .await
        .expect("405 应判定为 Streamable Http(POST-only)");
    assert_eq!(kind, TransportKind::StreamableHttp);
    h.abort();
}

#[tokio::test]
async fn 探测_404_返回notfound() {
    let (url, h) = spawn_server(
        Router::new().route("/mcp", get(|| async {
            simple_response(StatusCode::NOT_FOUND, "text/plain", "")
        })),
    )
    .await;
    let err = probe_transport(&url, Duration::from_secs(5)).await.unwrap_err();
    assert!(matches!(err, McpConnectError::NotFound(_)));
    h.abort();
}

#[tokio::test]
async fn 探测_401_返回unauthorized() {
    let (url, h) = spawn_server(
        Router::new().route("/mcp", get(|| async {
            simple_response(StatusCode::UNAUTHORIZED, "text/plain", "")
        })),
    )
    .await;
    let err = probe_transport(&url, Duration::from_secs(5)).await.unwrap_err();
    assert!(matches!(err, McpConnectError::Unauthorized(_)));
    h.abort();
}

#[tokio::test]
async fn 探测_500_返回server_error() {
    let (url, h) = spawn_server(
        Router::new().route("/mcp", get(|| async {
            simple_response(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", "")
        })),
    )
    .await;
    let err = probe_transport(&url, Duration::from_secs(5)).await.unwrap_err();
    assert!(matches!(err, McpConnectError::ServerError(_)));
    h.abort();
}

#[tokio::test]
async fn 探测_200_text_event_stream_含endpoint_判定sse() {
    let (url, h) = spawn_server(Router::new().route("/mcp", get(|| async {
        sse_response(vec!["event: endpoint\ndata: /msg?sessionId=ab\n\n".to_string()])
    })))
    .await;
    let kind = probe_transport(&url, Duration::from_secs(5))
        .await
        .expect("text/event-stream + event:endpoint 应判定为 SSE");
    assert_eq!(kind, TransportKind::Sse);
    h.abort();
}

#[tokio::test]
async fn 探测_200_event_stream_无endpoint_回退streamable_http() {
    let (url, h) = spawn_server(Router::new().route("/mcp", get(|| async {
        sse_response(vec!["data: hello\n\n".to_string()])
    })))
    .await;
    let kind = probe_transport(&url, Duration::from_secs(5))
        .await
        .expect("SSE 但首事件无 endpoint 应回退 Streamable Http");
    assert_eq!(kind, TransportKind::StreamableHttp);
    h.abort();
}

#[tokio::test]
async fn 探测_200_非event_stream_判定streamable_http() {
    let (url, h) = spawn_server(Router::new().route("/mcp", get(|| async {
        simple_response(StatusCode::OK, "application/json", r#"{"k":1}"#)
    })))
    .await;
    let kind = probe_transport(&url, Duration::from_secs(5))
        .await
        .expect("非 SSE 成功响应应判定为 Streamable Http");
    assert_eq!(kind, TransportKind::StreamableHttp);
    h.abort();
}

#[tokio::test]
async fn 探测_连接被拒_返回网络不可达() {
    // 绑定后立即 drop，端口释放 → 探测连接被拒
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let url = format!("http://{addr}/mcp");
    // 连接被拒不保证恒稳定为 NetworkUnreachable：在代理/沙箱网络环境下，本机回环已释放端口的
    // connect 可能被挂起直到 probe 外层 2s 超时，回落为 Timeout（两者均属"连接失败"的可重试瞬态）。
    let err = probe_transport(&url, Duration::from_secs(2)).await.unwrap_err();
    assert!(
        matches!(err, McpConnectError::Timeout(_) | McpConnectError::NetworkUnreachable(_)),
        "连接被拒应归为可重试的连接失败（NetworkUnreachable 或 Timeout），实际：{err:?}"
    );
}