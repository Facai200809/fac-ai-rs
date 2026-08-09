//! SSE Bridge——Redis pub/sub → axum SSE 事件流。
//!
//! Gateway chat 端点的响应侧：订阅 redis channel `agent:stream:{conversation_id}`，
//! 将 AG-UI 事件 JSON 原样转发为 SSE data 行，收到 RUN_FINISHED / RUN_ERROR 后关闭流。
//!
//! 设计要点：
//! - pub/sub 使用专用连接（不走 deadpool 连接池，pub/sub 需独占连接）
//! - 后台 tokio::task 消费 redis 消息推入 mpsc channel，axum SSE 读取 channel 发送给客户端
//! - 客户端断开 → receiver drop → sender send 返回 Err → 后台任务自动退出
//! - SSE idle 超时：120s 无事件则发送 RUN_ERROR 并关闭（worker 未启动 / 崩溃兜底）
//! - keep_alive：15s 发送 SSE comment 防代理超时

// selfcheck:ignore-coverage — SSE handler 含网络 IO，集成测试覆盖

use std::time::Duration;

use axum::response::{IntoResponse, sse::{Event, KeepAlive, Sse}};
use futures::StreamExt;
use tokio_stream::wrappers::ReceiverStream;

use crate::shared::redis::publisher;

/// SSE idle 超时——此时间内无任何事件则认为 worker 未启动 / 崩溃，发送 RUN_ERROR 并关闭流
const SSE_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// SSE keep-alive 间隔（防代理超时断连）
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// 构造 AG-UI SSE 流：订阅 redis channel → 逐条转发为 SSE data 行
///
/// 流程：
/// 1. 创建专用 redis 连接（pub/sub 不走连接池）
/// 2. 订阅 `agent:stream:{conversation_id}`
/// 3. 每条 redis 消息原样 JSON 作为 SSE data（agent 侧已完成 AG-UI 编码）
/// 4. 检测 RUN_FINISHED / RUN_ERROR → 发送后关闭流
/// 5. 客户端断开 → receiver drop → sender send 返回 Err → 后台任务退出
///
/// # 参数
/// - `redis_url`：Redis 连接 URL（AppState.redis_url）
/// - `conversation_id`：会话 ID（redis channel 路由键）
pub fn create_agui_sse_stream(
    redis_url: String,
    conversation_id: i64,
) -> impl IntoResponse {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, std::convert::Infallible>>(64);

    tokio::spawn(async move {
        // 建连 + 订阅（失败→发送 RUN_ERROR 事件→关闭）
        let client = match redis::Client::open(redis_url.as_str()) {
            Ok(c) => c,
            Err(e) => {
                send_run_error(&tx, &format!("Redis 连接失败: {e}")).await;
                return;
            }
        };
        let mut pubsub = match client.get_async_pubsub().await {
            Ok(p) => p,
            Err(e) => {
                send_run_error(&tx, &format!("Redis pub/sub 建连失败: {e}")).await;
                return;
            }
        };
        let channel = publisher::stream_channel(conversation_id);
        if let Err(e) = pubsub.subscribe(&channel).await {
            send_run_error(&tx, &format!("Redis 订阅失败: {e}")).await;
            return;
        }

        // 消费循环（idle 超时保护）
        let mut stream = pubsub.on_message();
        loop {
            let next = tokio::time::timeout(SSE_IDLE_TIMEOUT, stream.next()).await;

            match next {
                // 超时——无事件到达
                Err(_) => {
                    send_run_error(&tx, "SSE idle 超时（worker 未响应或已崩溃）").await;
                    break;
                }
                // 收到消息
                Ok(Some(msg)) => {
                    let payload: String = match msg.get_payload() {
                        Ok(p) => p,
                        Err(_) => continue,
                    };

                    // 原样转发（已经是 AG-UI 事件 JSON）
                    let event = Event::default().data(&payload);
                    if tx.send(Ok(event)).await.is_err() {
                        break; // 客户端断开
                    }

                    // 终态检测——发送后关闭流
                    if is_terminal(&payload) {
                        break;
                    }
                }
                // 流结束（redis 连接断开）
                Ok(None) => {
                    break;
                }
            }
        }
    });

    Sse::new(ReceiverStream::new(rx)).keep_alive(
        KeepAlive::new()
            .interval(SSE_KEEPALIVE_INTERVAL)
            .text("keep-alive"),
    )
}

/// 检测 AG-UI 事件是否为终态（RUN_FINISHED / RUN_ERROR）
///
/// 轻量检查：只需看 type 字段，无需完整反序列化。
pub(crate) fn is_terminal(payload: &str) -> bool {
    payload.contains("\"RUN_FINISHED\"") || payload.contains("\"RUN_ERROR\"")
}

/// 通过 channel 发送一个 RUN_ERROR 事件后关闭（连接 / 订阅失败兜底）
async fn send_run_error(
    tx: &tokio::sync::mpsc::Sender<Result<Event, std::convert::Infallible>>,
    message: &str,
) {
    let error_event = serde_json::json!({
        "type": "RUN_ERROR",
        "message": message,
    });
    let event = Event::default().data(error_event.to_string());
    let _ = tx.send(Ok(event)).await;
}
