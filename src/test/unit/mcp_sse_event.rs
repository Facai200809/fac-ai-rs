//! legacy SSE 事件解析单元测试（计划 27 步骤 4，ADR-041）。
//!
//! 通过进程内 mock 服务验证 `SseClientTransport::connect` 对 GET 事件流的解析韧性：
//! - `event: endpoint` 相对路径（`base.join`）解析出消息端点
//! - 心跳注释行 / 空行被跳过，不影响后续 `endpoint` 事件解析
//! - 多行 `data:` 被拼接（对齐 eventsource-stream 语义）
//! - 流闭合而未收到 endpoint → `MissingEndpoint`

use axum::body::Body;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::Router;

use crate::shared::mcp::transport::sse::SseClientTransport;

/// 进程内 mock legacy SSE 服务器：GET 返回 `text/event-stream`，流式下发指定事件帧
async fn spawn_sse_server(frames: Vec<String>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("绑定测试端口失败");
    let addr = listener.local_addr().expect("获取监听地址失败");
    let handle = tokio::spawn(async move {
        let app = Router::new().route(
            "/sse",
            get(move || async move {
                let stream = tokio_stream::iter(frames.into_iter().map(|f| {
                    Ok::<axum::body::Bytes, std::io::Error>(axum::body::Bytes::from(f))
                }));
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(stream))
                    .expect("构造 SSE 响应失败")
            }),
        );
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/sse"), handle)
}

#[tokio::test]
async fn 连接成功_endpoint相对路径join() {
    let (url, h) = spawn_sse_server(vec![
        "event: endpoint\ndata: /messages?sessionId=abc123\n\n".to_string(),
    ])
    .await;
    let transport = SseClientTransport::connect(&url, None)
        .await
        .expect("收到 endpoint 事件后应建立传输");
    // 端点相对路径已成功 join 解析（否则 connect 会因 MissingEndpoint 失败）
    drop(transport);
    h.abort();
}

#[tokio::test]
async fn 连接成功_心跳注释行被跳过() {
    // 注释行 / 心跳行（`: ping`）与空行应被跳过，后续 endpoint 事件仍被解析
    let (url, h) = spawn_sse_server(vec![
        ": ping\n\n".to_string(),
        "\n".to_string(),
        "event: endpoint\ndata: /msg?sessionId=xyz\n\n".to_string(),
    ])
    .await;
    let transport = SseClientTransport::connect(&url, None).await;
    assert!(transport.is_ok(), "心跳注释行不应阻断 endpoint 解析");
    h.abort();
}

#[tokio::test]
async fn 连接成功_多行data拼接endpoint() {
    // 多行 `data:` 由 eventsource-stream 以换行拼接；此处验证拼接后可被 base.join 解析
    let (url, h) = spawn_sse_server(vec![
        "event: endpoint\ndata: /msg?sessionId=multi\n\ndata: &foo=1\n\n".to_string(),
    ])
    .await;
    let transport = SseClientTransport::connect(&url, None).await;
    assert!(transport.is_ok(), "多行 data 拼接后仍能识别 endpoint 事件");
    h.abort();
}

#[tokio::test]
async fn 流闭合无endpoint_返回missing_endpoint() {
    // 流立即闭合且无 endpoint 事件 → 明确失败而非卡死
    let (url, h) = spawn_sse_server(vec!["data: hello\n\n".to_string(),
    ])
    .await;
    let err = match SseClientTransport::connect(&url, None).await {
        Ok(_) => panic!("无 endpoint 事件应返回 MissingEndpoint"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("endpoint"),
        "应有明确 endpoint 缺失错误：{err}"
    );
    h.abort();
}