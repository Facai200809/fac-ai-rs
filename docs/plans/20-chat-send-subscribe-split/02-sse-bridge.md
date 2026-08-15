# 步骤 02：SSE bridge 增强（订阅就绪注入 + 移除 idle 假错误）

> 文件：`src/gateway/service/sse.rs`
> 依赖：[步骤 01](./01-basic-types.md)（`subscription_ready_raw` 构造函数）

---

## 目标

增强 `create_agui_sse_stream`：订阅建立后**立即**注入 RAW 就绪确认事件（先订阅后发送时序的确认信号），并**移除** idle 超时假 `RUN_ERROR` 兜底（订阅与发送解耦后，"无事件"是合法常态）。函数签名不变，GET /chat/stream 与既有调用方零改动接入。

---

## 模块结构

```
src/gateway/service/
└── sse.rs    ← create_agui_sse_stream 内部增强（无新增文件）
```

---

## 核心定义

```rust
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

/// SSE keep-alive 间隔（防代理超时断连）——保留
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

// 删除：const SSE_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// 构造 AG-UI SSE 流：订阅 redis channel → 注入就绪 RAW 事件 → 逐条透传
///
/// 流程：
/// 1. 创建专用 redis 连接（pub/sub 不走连接池）
/// 2. 订阅 `agent:stream:{conversation_id}`
/// 3. 订阅成功 → 注入订阅就绪 RAW 事件（`subscription_ready_raw`，尽力而为）
/// 4. 每条 redis 消息原样 JSON 作为 SSE data（agent 侧已完成 AG-UI 编码）
/// 5. 检测 RUN_FINISHED / RUN_ERROR → 发送后关闭流
/// 6. 客户端断开 → receiver drop → sender send 返回 Err → 后台任务退出
/// 7. 无 idle 超时：无 run 期间 keep-alive（15s comment）长挂连接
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
        // 1. 建连 + 订阅（失败 → send_run_error（真实错误）→ 返回，逻辑保留）
        let client = match redis::Client::open(redis_url.as_str()) { ... };
        let mut pubsub = match client.get_async_pubsub().await { ... };
        let channel = publisher::stream_channel(conversation_id);
        if let Err(e) = pubsub.subscribe(&channel).await { ... }

        // 2. 订阅建立 → 注入订阅就绪 RAW 事件（ADR-026）
        //    - 保证是客户端收到的第一条 data 行
        //    - 尽力而为：客户端已断开时 `let _ =` 忽略
        let ready = subscription_ready_raw(conversation_id);
        let _ = tx
            .send(Ok(Event::default().data(serde_json::to_string(&ready).unwrap_or_default())))
            .await;

        // 3. 消费循环（ADR-026：移除 idle 超时，改用无限等待）
        //    - 收到消息 → 原样转发；is_terminal → 发送后 break
        //    - 流结束（redis 连接断开，Ok(None)）→ break
        //    - 客户端断开 → tx.send 返回 Err → break
        let mut stream = pubsub.on_message();
        loop {
            match stream.next().await {
                Some(msg) => {
                    let payload: String = match msg.get_payload() { ... };
                    let event = Event::default().data(&payload);
                    if tx.send(Ok(event)).await.is_err() { break; }
                    if is_terminal(&payload) { break; }
                }
                None => break,
            }
        }
    });

    Sse::new(ReceiverStream::new(rx)).keep_alive(
        KeepAlive::new()
            .interval(SSE_KEEPALIVE_INTERVAL)
            .text("keep-alive"),
    )
}

/// 检测 AG-UI 事件是否为终态（RUN_FINISHED / RUN_ERROR）——保留，逻辑不变
pub(crate) fn is_terminal(payload: &str) -> bool { ... }

/// 通过 channel 发送一个 RUN_ERROR 事件后关闭——保留，仅真实错误（连接/订阅失败）使用
async fn send_run_error(
    tx: &tokio::sync::mpsc::Sender<Result<Event, std::convert::Infallible>>,
    message: &str,
) { ... }
```

---

## 调用关系

```
GET /chat/stream handler（步骤 04）
        │ create_agui_sse_stream(redis_url, conversation_id)
        ▼
sse.rs bridge
        ├─ 订阅 agent:stream:{conversation_id}（publisher::stream_channel，复用）
        ├─ 注入 subscription_ready_raw() 就绪事件（步骤 01）──► 首条 SSE data
        ├─ 透传 worker 发布的 AG-UI 事件 ──► SSE data 行
        └─ 终态（is_terminal）→ 关闭；keep-alive 15s 长挂
```

---

## 设计要点

1. **签名不变 = ADR-026 决策 2 的直接落地**：`create_agui_sse_stream(redis_url, conversation_id)` 对外接口保持，POST /chat 改造前的调用方式与 GET /chat/stream 完全一致，bridge 复用成本趋近于零（验证 README「方案合理性确认」）。

2. **就绪事件在订阅成功回调后、消费循环前发送**：保证它是客户端收到的**第一条** data 行，语义为「订阅已建立，可 POST 发送」。若放在消费循环内，可能与 worker 事件竞争首条位置，破坏「先订阅后发送」时序的确定性。

3. **就绪事件尽力而为**：`let _ =` 忽略发送失败——客户端在订阅确认到达前断开是合法场景（如用户取消页面），无需重试或告警；`serde_json::to_string` 对 `subscription_ready_raw` 不可能失败（纯静态 JSON），`unwrap_or_default` 兜底即可（不引入 `?` 破坏 spawn 闭包签名）。

4. **idle 超时移除是语义纠偏**：原 `SSE_IDLE_TIMEOUT`（120s）注入假 `RUN_ERROR` 的前提是「POST 请求 = 订阅，worker 未响应 = 异常」；拆分后订阅通道独立存在，"无 run 事件"是合法常态（挂起等待 / 空闲会话）。移除后 keep-alive（15s comment）继续维持连接活性，worker 全挂的感知职责由 POST 受理响应 + 前端发送侧超时承担（ADR-026 决策 5）。

5. **真实错误仍发 RUN_ERROR**：连接失败 / 订阅失败 / redis 断开（`Ok(None)`）是订阅通道**自身无法建立或中断**的真实错误，必须让前端立即感知——这与被移除的「无事件假错误」本质不同（一个有真实故障、一个是常态），`send_run_error` 与 `is_terminal` 原样保留。

6. **边界情况**：订阅建立时 run 可能已在进行（事件已发布过）——pub/sub 无持久化，订阅之前的窗口事件本就收不到（ADR-026 明确不补发），就绪事件后收到的是**订阅之后**的全部事件，前端以 DB + REST 拉取补齐窗口（非本计划范围）。
