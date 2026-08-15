//! SSE Bridge——Redis pub/sub → axum SSE 事件流。
//!
//! Gateway chat 端点的响应侧：订阅 redis channel `agent:stream:{conversation_id}`，
//! 将 AG-UI 事件 JSON 原样转发为 SSE data 行，收到 RUN_FINISHED / RUN_ERROR 后关闭流。
//!
//! ADR-026 变更：
//! - 订阅建立后立即注入订阅就绪 RAW 事件（先订阅后发送时序的确认信号）
//! - 移除 idle 超时假 RUN_ERROR 兜底——订阅与发送解耦后，"无事件"是订阅通道的
//!   合法常态（keep-alive 长挂），worker 感知职责归还 POST 受理响应与前端超时策略
//! - 连接 / 订阅失败仍发送真实 RUN_ERROR 后关闭（真实错误信号，区别于被移除的 idle 假错误）
//!
//! 设计要点：
//! - pub/sub 使用专用连接（不走 deadpool 连接池，pub/sub 需独占连接）
//! - 后台 tokio::task 消费 redis 消息推入 mpsc channel，axum SSE 读取 channel 发送给客户端
//! - 客户端断开 → receiver drop → 后台任务经 tx.closed() 或 send 失败感知并退出（redis 订阅自动取消）
//! - keep_alive：15s 发送 SSE comment 防代理超时

// selfcheck:ignore-coverage — SSE handler 含网络 IO，集成测试覆盖

use std::time::Duration;

use axum::response::{IntoResponse, sse::{Event, KeepAlive, Sse}};
use futures::StreamExt;
use tokio_stream::wrappers::ReceiverStream;

use crate::shared::redis::publisher;
use crate::shared::schema::agui::subscription_ready_raw;

/// SSE keep-alive 间隔（防代理超时断连）
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// 构造 AG-UI SSE 流：订阅 redis channel → 注入就绪 RAW 事件 → 逐条透传
///
/// 流程：
/// 1. 创建专用 redis 连接（pub/sub 不走连接池）
/// 2. 订阅 `agent:stream:{conversation_id}`
/// 3. 订阅成功 → 注入订阅就绪 RAW 事件（`subscription_ready_raw`，尽力而为）
/// 4. 每条 redis 消息原样 JSON 作为 SSE data（agent 侧已完成 AG-UI 编码）
/// 5. 检测 RUN_FINISHED / RUN_ERROR → 发送后关闭流
/// 6. 客户端断开 → receiver drop → 后台任务经 `tx.closed()` / send 失败感知并退出
/// 7. 无 idle 超时：无 run 期间 keep-alive（15s）长挂连接（仅客户端在线时保持）
///
/// # 参数
/// - `redis_url`：Redis 连接 URL（AppState.redis_url）
/// - `conversation_id`：会话 ID（redis channel 路由键）
///
/// # 签名不变（ADR-026 决策 2：bridge 零改动复用）
pub fn create_agui_sse_stream(
    redis_url: String,
    conversation_id: i64,
) -> impl IntoResponse {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, std::convert::Infallible>>(64);

    tokio::spawn(async move {
        // 建连 + 订阅（失败→发送真实 RUN_ERROR 事件→关闭）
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

        // 订阅建立 → 注入订阅就绪 RAW 事件（ADR-026）
        // - 在消费循环前发送，保证它是客户端收到的第一条 data 行，
        //   语义为「订阅已建立，可 POST /chat 发送」（先订阅后发送时序）
        // - 尽力而为：客户端在就绪确认到达前断开是合法场景，`let _ =` 忽略；
        //   `unwrap_or_default` 兜底（就绪事件为纯静态 JSON，序列化不可能失败）
        let ready = subscription_ready_raw(conversation_id);
        let _ = tx
            .send(Ok(Event::default().data(
                serde_json::to_string(&ready).unwrap_or_default(),
            )))
            .await;

        // 消费循环（ADR-026：移除 idle 超时，无事件期间无限等待 keep-alive 长挂）
        // - 收到消息 → 原样转发；is_terminal → 发送后 break
        // - 流结束（redis 连接断开，Ok(None)）→ break
        // - 客户端断开 → tx.send 返回 Err → break；无后续消息时经 tx.closed() 及时退出
        //   （移除 idle 超时后若只靠 send 失败感知断开，客户端断开后无消息到达时
        //     后台任务会永久阻塞在 stream.next() 上，泄漏 redis 订阅连接——api-contract
        //     §5 声明「客户端断开 → 后台 redis 订阅自动取消」，必须闭环）
        let mut stream = pubsub.on_message();
        loop {
            tokio::select! {
                msg = stream.next() => {
                    match msg {
                        // 收到消息
                        Some(msg) => {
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
                        None => {
                            break;
                        }
                    }
                }
                // 客户端断开：SSE 消费端（receiver）随 HTTP 连接释放而 drop，此处即刻退出
                _ = tx.closed() => {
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

/// 通过 channel 发送一个 RUN_ERROR 事件后关闭（仅真实错误：连接 / 订阅失败）
///
/// ADR-026 移除 idle 超时假 RUN_ERROR 后，本函数只承担真实故障信号——
/// 订阅通道自身无法建立 / 中断时必须让前端立即感知。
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
