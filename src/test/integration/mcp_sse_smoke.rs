//! legacy SSE 端到端冒烟测试（计划 27 步骤 7，ADR-041）。
//!
//! 进程内起 mock legacy SSE 服务（GET 事件流 + POST 消息端点 + 异步 202 回执），
//! 用 `connect_and_list_tools(transport=Sse)` 走完整握手（initialize / initialized / tools/list），
//! 验证「HTTP+SSE 向后兼容」链路可正常拉取远程工具清单——这是多传输改造的核心验收。
//!
//! 不依赖外网：mock 服务跑在 127.0.0.1 回环端口，`#[tokio::test]` 常跑（非 #[ignore]）。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio_stream::wrappers::ReceiverStream;
use futures::StreamExt;
use tokio::sync::mpsc;

use axum::body::{to_bytes, Body, Bytes as BodyBytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;

use crate::shared::mcp::client::connect_and_list_tools;
use crate::shared::schema::mcp::McpTransport;

#[derive(Clone)]
struct Ctx {
    tx: Arc<Mutex<Option<mpsc::Sender<BodyBytes>>>>,
}

impl Ctx {
    fn push(&self, frame: String) {
        let guard = self.tx.lock().unwrap();
        if let Some(sender) = guard.as_ref() {
            let _ = sender.try_send(BodyBytes::from(frame));
        }
    }
}

/// 读取 POST 的 JSON-RPC 请求，按 method/id 构造对应 SSE 回执帧
fn respond_to_request(body: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return vec![];
    };
    let id = v.get("id").cloned();
    let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
    // 通知（id 为 null）无需回执
    let Some(id) = id else {
        return vec![];
    };

    let result = match method {
        "initialize" => {
            // 回显 client 的 protocolVersion，保证握手版本匹配
            let pv = v
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|p| p.as_str())
                .unwrap_or("2024-11-05")
                .to_string();
            serde_json::json!({
                "protocolVersion": pv,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "mock-sse", "version": "0.1" }
            })
        }
        "tools/list" => {
            serde_json::json!({
                "tools": [{
                    "name": "mock_add",
                    "description": "求两数之和",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "a": { "type": "number" },
                            "b": { "type": "number" }
                        },
                        "required": ["a", "b"]
                    }
                }]
            })
        }
        _ => return vec![], // 其他请求类型不回执（通知已在上方过滤）
    };

    let resp = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result });
    vec![format!("event: message\ndata: {}\n\n", resp.to_string())]
}

async fn handle_get(State(ctx): State<Ctx>) -> Response {
    let (tx, rx) = mpsc::channel::<BodyBytes>(64);
    *ctx.tx.lock().unwrap() = Some(tx);

    // 首帧下发 endpoint 事件（相对路径 join + sessionId）
    ctx.push("event: endpoint\ndata: /message?sessionId=smoke-1\n\n".to_string());

    let stream = ReceiverStream::new(rx)
        .map(|b| Ok::<BodyBytes, std::io::Error>(b));
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("connection", "keep-alive")
        .body(Body::from_stream(stream))
        .expect("构造 SSE 响应失败")
}

async fn handle_post(State(ctx): State<Ctx>, body: Body) -> Response {
    let bytes = match to_bytes(body, 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let body_str = String::from_utf8_lossy(&bytes).to_string();
    // push 回执到 GET 事件流；POST 本身返回 202 空体（异步回执形态）
    for frame in respond_to_request(&body_str) {
        ctx.push(frame);
    }
    StatusCode::ACCEPTED.into_response()
}

/// 启动 mock legacy SSE 服务，返回入口 URL
async fn spawn_sse_mock() -> (String, tokio::task::JoinHandle<()>) {
    let ctx = Ctx {
        tx: Arc::new(Mutex::new(None)),
    };
    let app = Router::new()
        .route("/sse", get(handle_get))
        .route("/message", post(handle_post))
        .with_state(ctx);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("绑定测试端口失败");
    let addr = listener.local_addr().expect("获取监听地址失败");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/sse"), handle)
}

// ── 用例 ───────────────────────────────────────────────────────

#[tokio::test]
async fn sse传输_完整握手并拉取工具清单() {
    let (url, server_handle) = spawn_sse_mock().await;

    let (_conn, tools) = connect_and_list_tools(
        "mock-sse",
        &url,
        McpTransport::Sse,
        None,
        Duration::from_secs(10),
    )
    .await
    .expect("legacy SSE 握手 + 工具拉取应成功");

    assert_eq!(tools.len(), 1, "应拉到 1 个工具");
    assert_eq!(tools[0].name, "mock_add");
    assert!(!tools[0].description.is_empty());

    // inputSchema 结构化可读
    assert_eq!(tools[0].schema["required"][0], serde_json::json!("a"));
    server_handle.abort();
}

#[tokio::test]
async fn auto传输_探测识别为sse并拉取工具() {
    let (url, server_handle) = spawn_sse_mock().await;

    let (_conn, tools) = connect_and_list_tools(
        "mock-sse-auto",
        &url,
        McpTransport::Auto,
        None,
        Duration::from_secs(10),
    )
    .await
    .expect("Auto 探测应识别为 SSE 并完成握手");

    assert_eq!(tools[0].name, "mock_add", "Auto 探测路径也应拉到工具");
    server_handle.abort();
}