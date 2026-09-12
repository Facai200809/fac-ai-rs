# 步骤 4：gateway 订阅桥改造（补发 + 实时）

> 文件：`src/gateway/service/sse.rs`（+ 调用方 handler 注入会话状态）
> 依赖：[步骤 1](./01-shared-redis-stream-primitives.md)

---

## 目标

把 SSE 桥从 pub/sub 订阅改造为"Stream 统一两用"：订阅建立时判定会话运行态——非 running 不补发；running 则**必发一条 `RUN_STARTED`**（runId 取 run_meta），未落盘 turn stream 存在则按序**原样重放** delta，随后 XREAD 切实时增量；保留订阅就绪 RAW 事件与终态关闭。多实例用独立 XREAD（广播），禁 consumer group。

---

## 模块结构

```
src/gateway/service/
├── sse.rs   ← create_agui_sse_stream 改造（pubsub → turn_stream 原语）
```
调用方：chat stream handler 在入参补 `conversation_status: &str`（由 handler 查询 DB `conversation.status` 传入）。

---

## 核心定义

```rust
/// 入口签名调整：新增 conversation_status（'running' / 其他），供判定是否补发
pub fn create_agui_sse_stream(
    pool: deadpool_redis::Pool,      // 原只用 redis_url；本次改用连接池（XREAD 需 pool）
    conversation_id: i64,
    conversation_status: &str,       // 新增：当前会话状态（handler 查询后注入）
) -> impl IntoResponse {
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(64);

    tokio::spawn(async move {
        // 1) 订阅建立 → 注入就绪 RAW（ADR-026，保留在首）
        send(subscription_ready_raw(conversation_id));

        // 2) 判定运行态（conversation_status == "running"）
        if conversation_status == "running" {
            // 3) 取未落盘单 turn 事件流，按"流内是否自含 RUN_STARTED"分派
            let events = turn_stream::xrange_all(&pool, conversation_id).await?;
            match events.first() {
                // 3a) 流首条即 RUN_STARTED（run 首轮）→ 原样重放整流，runId 天然正确
                Some((_, json0)) if is_run_started(json0) => {
                    for (_, event_json) in &events { send(event_json); }
                }
                // 3b) 流存在但首条非 RUN_STARTED（run 内第 N turn）→ run_meta 兜底前插再重放
                Some(_) => {
                    if let Some(meta) = turn_stream::get_run_meta(&pool, conversation_id).await {
                        send(run_started_raw(thread_id_of(conversation_id), &meta.run_id));
                    }
                    for (_, event_json) in &events { send(event_json); }
                }
                // 3c) 流不存在/空 → 仅 run_meta 构造 RUN_STARTED，不重放
                None => {
                    if let Some(meta) = turn_stream::get_run_meta(&pool, conversation_id).await {
                        send(run_started_raw(thread_id_of(conversation_id), &meta.run_id));
                    }
                }
            }
            // 4) 游标边界 = 重放到的最后 entry id（XREAD 从其后实时）
            let last_id_cursor = String::new();   // 由 xrange_all 返回并推进
            // 5) 实时：XREAD 阻塞自游标后读，独立/广播语义
            read_realtime_loop(&pool, conversation_id, last_id_cursor, &tx).await;
        } else {
            // 非 running：不补发（前端走 REST 拉历史），但可长挂 keep-alive
            keepalive_loop(&tx).await;
        }
    });

    Sse::new(ReceiverStream::new(rx)).keep_alive(
        KeepAlive::new().interval(SSE_KEEPALIVE_INTERVAL).text("keep-alive"),
    )
}

/// 实时/重放续接循环：XREAD 自 from_id 后读 → 透传 → 终态 break
async fn read_realtime_loop(
    pool: &Pool, conversation_id: i64, from_id: String, tx: &Sender<...>,
) {
    loop {
        // 独立 XREAD（不 group）→ 广播，多实例各收全量
        match turn_stream::xread_block(pool, conversation_id, &from_id, BLOCK_MS).await {
            Ok(Some((id, event_json, deleted))) => {
                from_id = advance_cursor(&id);                 // 推进游标
                if send_raw(tx, &event_json) { /* 失败即客户端断开 → break */ }
                if deleted { from_id = "0".into(); }           // key 重建 → 游标归零
                if is_terminal(&event_json) { break; }         // 终态关闭
            }
            Ok(None) => { /* 超时无新事件，continue */ }
            Err(_) => { warn!; tokio::time::sleep(RETRY).await; }
        }
    }
}
```

**RUN_STARTED 来源分派（F1 定稿）**：按"流内是否自含 RUN_STARTED"分派——run 首轮流首条即 `RUN_STARTED`，直接原样重放整流取正确 runId（无需 run_meta）；run 内第 N turn 流内无 `RUN_STARTED`，则用 run_meta 构造一条前插（run_meta 仅作**兜底来源**）；流空同样用 run_meta 构造且不重放。这样绕开 agent 写 run_meta 与 XADD 之间的时序窗口——即便订阅发生在"RUN_STARTED 已入流、run_meta 未写"瞬间，前端仍能从流内拿到 run 起始。

---

## 调用关系

```
stream handler（查 conversation.status，注入）
        │
        ▼
create_agui_sse_stream(pool, conversation_id, status)
        │ running?
        ├─ 是：xrange_all 分流——
        │      流首条 RUN_STARTED → 整流原样重放
        │      有流无 RUN_STARTED → run_meta 发 RUN_STARTED + 重放
        │      流空 → run_meta 发 RUN_STARTED（不重放）
        │      xread_block ← 游标后实时 → 透传 → is_terminal break
        └─ 否：keepalive_loop（前端走 REST）
```

---

## 设计要点

1. **运行态判定在 gateway**：`conversation_status` 由 handler 查询 `chat_conversations.status` 注入（排除 'waiting' 等）。把状态查询放 handler 而非桥内，保持 `sse.rs` 只做流逻辑。
2. **为什么必发 RUN_STARTED**：AG-UI 边界事件；缺则前端 reducer 收到后续 `TEXT_MESSAGE_CONTENT` 等增量时报错（ADR-049 决策 5）。runId 必须与实时一致——流自含 RUN_STARTED 时取流内，否则取 run_meta。
3. **按流内是否自含分派（F1，绕开时序窗口）**：run 首轮流首条即 `RUN_STARTED` → 整流原样重放，runId 即 agent 写入、天然正确；run 内第 N turn 流内无 `RUN_STARTED` → run_meta 构造前插（兜底来源）；流空 → 仅 run_meta 构造。不盲目"跳过流内"，也不依赖"run_meta 必定先于流可读"。极端（流内无且 run_meta 缺失）→ warn 并跳过，前端可能报 run 上下文错，属桥接极限容差。
4. **游标衔接**：补发段读到"当前 max entry id"，实时从该 id **之后** XREAD——以订阅时刻流位置为界，不重不漏；key 重建（deleted）时游标归零，防死等/漏事件。
5. **多实例广播**：`xread_block` 用无 group 的独立 XREAD，每个连接/实例各读全量；禁 XREADGROUP（ADR-049 决策 4）。
6. **保留既有行为**：订阅就绪 RAW（首行）、keep_alive 15s、终态 `is_terminal` 关闭、客户端断开 `tx.closed()` 即退、真实错误 `send_run_error`。非 running 分支维持长挂 keep-alive（无补发），与 ADR-026"无 run 期间长挂"语义一致。