//! SSE Bridge——Redis Stream（单 turn 事件流）→ axum SSE 事件流。
//!
//! Gateway chat 端点的响应侧：订阅 `agent:stream:{conversation_id}`（Redis Stream），
//! 将 AG-UI 事件 JSON 原样转发为 SSE data 行，收到 RUN_FINISHED / RUN_ERROR 后关闭流。
//!
//! ADR-049 变更：将事件通道由 pub/sub（即发即弃）升级为统一 Redis Stream。
//! 前端对既有 `GET /chat/stream` 的再次订阅（语义=重连）建立时：
//! - 会话**运行态（running）**：先补发一条 `RUN_STARTED`（必发边界事件，runId 与实时一致）
//!   + 未落盘单 turn 事件流按序原样重放，再切实时增量（非阻塞 XREAD + 间隔轮询）；
//! - 会话**非运行态**：不补发（前端走 REST 拉已落盘历史），但**仍实时 XREAD 转发**——
//!   从订阅时刻「之后」的新事件起读，保证「先建 SSE 再 POST /chat」的常态链路能收到实时流
//!   （ADR-026 始终转发语义；ADR-049 只给运行态加补发，不砍实时）。
//!
//! ADR-026 保留：
//! - 订阅建立后立即注入订阅就绪 RAW 事件（先订阅后定时序确认）
//! - 无 idle 超时：无事件期间 keep-alive 长挂（仅客户端在线时保持）
//!
//! 设计要点：
//! - 多 gateway 实例：实时用**独立 XREAD**（不带 consumer group），每个连接各收全量；
//!   严禁 XREADGROUP（会把事件在各 consumer 间瓜分）
//! - 实时用**非阻塞 XREAD + 客户端间隔轮询**，不用 XREAD BLOCK——redis-rs async 的
//!   multiplexed connection 对阻塞命令有 `response_timeout`(500ms) 提前掐断（空闲流上抛
//!   `timed out`）与连接毒化（复用池 broken pipe）两坑（详见 [`turn_stream`] 模块注释）。
//!   非阻塞秒回、不占连接、与客户端读超时无关。空闲 sleep 100ms，事件活跃时连续排空。
//! - turn end 删流重建自洽：entry ID 随时间戳单调递增，新 turn id 必然大于旧游标，
//!   XREAD from 旧 id 天然取全量新条目，无需处理 key 重建
//! - 客户端断开 → tx 发送失败 / tx.closed() → 后台任务退出

// selfcheck:ignore-coverage — SSE handler 含网络 IO，集成测试覆盖

use std::time::Duration;

use axum::response::{IntoResponse, sse::{Event, KeepAlive, Sse}};
use tokio_stream::wrappers::ReceiverStream;

use crate::shared::redis::turn_stream;
use crate::shared::schema::agui::subscription_ready_raw;

/// 会话级实时轮的 keep-alive 间隔（防代理超时断连）
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// 实时轮询的空闲 sleep 间隔：空闲无事件时 sleep 此值再查。
///
/// 采用"非阻塞 XREAD + 客户端间隔轮询"，**不用 XREAD BLOCK**——redis-rs async 走
/// multiplexed connection，对阻塞命令有两处致命坑（见 [`turn_stream`] 模块注释）：
/// 1) 自带默认 `response_timeout=500ms`，空闲流上真阻塞超 500ms 被客户端掐断，抛 `timed out`；
/// 2) 阻塞命令可能毒化连接，复用池中后续命令命中即 broken pipe。
/// 非阻塞 XREAD 秒回、不占连接、与客户端读超时无关。取 100ms 保打字机低延迟。
const REALTIME_POLL_INTERVAL: Duration = Duration::from_millis(100);
/// 单次非阻塞 XREAD 批量读取上限：事件连续到来时快速排空 + 批量转发
const REALTIME_BATCH: usize = 64;
/// redis 读取失败后的重试间隔（ms）
const RETRY_INTERVAL: Duration = Duration::from_millis(500);

/// 构造 AG-UI SSE 流：订阅 Redis Stream → 运行态判定 → 补发 + 实时透传
///
/// # 参数
/// - `pool`：Redis 连接池（AppState.redis_pool，turn_stream 原语基于池）
/// - `conversation_id`：会话 ID（stream key 路由键）
/// - `conversation_status`：会话状态（handler 查询 `conversation.status` 注入）。
///   仅 `"running"` 补发；其余（finished / error / waiting / stopped）不补发。
pub fn create_agui_sse_stream(
    pool: deadpool_redis::Pool,
    conversation_id: i64,
    conversation_status: &str,
) -> impl IntoResponse {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, std::convert::Infallible>>(64);
    // 转 owned：供『static 后台任务捕获（入参 &str 仅函数体内有效）
    let conversation_status = conversation_status.to_string();

    tokio::spawn(async move {
        // 1) 订阅建立 → 注入订阅就绪 RAW 事件（ADR-026，尽力而为）
        let ready = subscription_ready_raw(conversation_id.into());
        let _ = tx
            .send(Ok(Event::default().data(
                serde_json::to_string(&ready).unwrap_or_default(),
            )))
            .await;

        // 2) 实时续读游标。运行态先补发（replay）并以重放末条 id 续读；非运行态无补发，
        //    用 end_cursor 钉到当前流末端（空流为 "0"，天然只取订阅之后增量）。
        //    补发不改变实时语义——两类最终汇入同一非阻塞 XREAD 轮询（ADR-049 广播语义）。
        if conversation_status == "running" {
            // 2a) 取未落盘单 turn 事件流，按"流内是否自含 RUN_STARTED"分派补发
            let events = match turn_stream::xrange_all(&pool, conversation_id).await {
                Ok(ev) => ev,
                Err(e) => {
                    send_run_error(&tx, &format!("Redis 补发读取失败: {e}")).await;
                    return;
                }
            };

            // 2b) 分派补发 RUN_STARTED：
            //     - 流首条即 RUN_STARTED（run 首轮）→ 原样重放整流，runId 天然正确
            //     - 流首条非 RUN_STARTED（run 内第 N turn）或流空
            //       → 用 run_meta 构造必发 RUN_STARTED（runId 与实时一致）
            match events.first() {
                Some(first) if is_run_started(&first.event_json) => {
                    for e in &events {
                        if send_raw(&tx, &e.event_json).await.is_err() {
                            return; // 客户端断开
                        }
                    }
                }
                _ => {
                    send_or_skip_run_started(&pool, &tx, conversation_id).await;
                    for e in &events {
                        if send_raw(&tx, &e.event_json).await.is_err() {
                            return; // 客户端断开
                        }
                    }
                }
            }

            // 2c) 实时续读游标 = 已重放的最后 entry id；流空用 "0"（新 run 尚未写事件）
            let mut from_id = events
                .last()
                .map(|e| e.id.clone())
                .unwrap_or_else(|| "0".into());
            realtime_loop(&pool, conversation_id, &mut from_id, &tx).await;
        } else {
            // 非运行态：无补发。end_cursor 钉到当前流末端（空流 "0"），再进同一实时轮询，
            // 保证"先建 SSE 再 POST /chat"的常态链路能收到 run 开始后的实时事件。
            let mut from_id = match turn_stream::end_cursor(&pool, conversation_id).await {
                Ok(id) => id,
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "读取实时起点失败，按 0 起");
                    "0".to_string()
                }
            };
            realtime_loop(&pool, conversation_id, &mut from_id, &tx).await;
        }
    });

    Sse::new(ReceiverStream::new(rx)).keep_alive(
        KeepAlive::new()
            .interval(SSE_KEEPALIVE_INTERVAL)
            .text("keep-alive"),
    )
}

/// 实时轮询主循环：**非阻塞** XREAD + 空闲 sleep，原样透传直至终态或客户端断开。
///
/// - 有事件：连续续读（不 sleep）快速排空，缩短增量到客户端的延迟；
/// - 空闲：sleep [`REALTIME_POLL_INTERVAL`] 后重查；
/// - 读失败不致命：warn + sleep [`RETRY_INTERVAL`] 后重试（非阻塞 XREAD 秒回，
///   不会触发 redis-rs 对阻塞命令的 `response_timeout`，也不会毒化连接）。
async fn realtime_loop(
    pool: &deadpool_redis::Pool,
    conversation_id: i64,
    from_id: &mut String,
    tx: &tokio::sync::mpsc::Sender<Result<Event, std::convert::Infallible>>,
) {
    loop {
        match turn_stream::xread(pool, conversation_id, from_id, REALTIME_BATCH).await {
            Ok(entries) if entries.is_empty() => {
                tokio::time::sleep(REALTIME_POLL_INTERVAL).await;
            }
            Ok(entries) => {
                for e in &entries {
                    *from_id = e.id.clone();
                    if send_raw(tx, &e.event_json).await.is_err() {
                        return; // 客户端断开
                    }
                    if is_terminal(&e.event_json) {
                        return; // 终态关闭
                    }
                }
                // 有事件：不 sleep，立即续读排空
            }
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "读取实时事件失败，稍后重试");
                tokio::time::sleep(RETRY_INTERVAL).await;
            }
        }
    }
}

/// 运行态但流内无 RUN_STARTED 时：从 run_meta 取 runId 构造必发的 RUN_STARTED
///
/// 极端（run_meta 缺失）→ warn 并跳过（桥接极限容差，前端可能报 run 上下文错）。
async fn send_or_skip_run_started(
    pool: &deadpool_redis::Pool,
    tx: &tokio::sync::mpsc::Sender<Result<Event, std::convert::Infallible>>,
    conversation_id: i64,
) {
    match turn_stream::get_run_meta(pool, conversation_id).await {
        Ok(Some(meta)) => {
            let ev = serde_json::json!({
                "type": "RUN_STARTED",
                "threadId": conversation_id.to_string(),
                "runId": meta.run_id,
            });
            let _ = tx.send(Ok(Event::default().data(ev.to_string()))).await;
        }
        Ok(None) => {
            tracing::warn!(
                conversation_id,
                "运行态订阅但 run_meta 缺失，无法构造必发的 RUN_STARTED"
            );
        }
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "读取 run_meta 失败");
        }
    }
}

/// 通过 channel 发送一条 SSE data 行（原文透传 AG-UI 事件 JSON）
async fn send_raw(
    tx: &tokio::sync::mpsc::Sender<Result<Event, std::convert::Infallible>>,
    payload: &str,
) -> Result<(), ()> {
    tx.send(Ok(Event::default().data(payload))).await.map_err(|_| ())
}

/// 检测 AG-UI 事件是否为终态（RUN_FINISHED / RUN_ERROR）
///
/// 轻量检查：只需看 type 字段，无需完整反序列化。
pub(crate) fn is_terminal(payload: &str) -> bool {
    payload.contains("\"RUN_FINISHED\"") || payload.contains("\"RUN_ERROR\"")
}

/// 检测 AG-UI 事件是否为 run 起始（RUN_STARTED）
fn is_run_started(payload: &str) -> bool {
    payload.contains("\"RUN_STARTED\"")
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
    let _ = tx.send(Ok(Event::default().data(error_event.to_string()))).await;
}