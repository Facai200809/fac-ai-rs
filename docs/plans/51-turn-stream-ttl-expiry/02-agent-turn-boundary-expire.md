# 步骤 2：agent turn 边界置 60s TTL + 新 turn 前 DEL 重建

> 文件：`src/agent/provider/stream_sink.rs`（+ `loop_engine.rs` 挂点语义核对）
> 依赖：[步骤 1](./01-turn-stream-ttl-primitives.md)

---

## 目标

把 turn 事件流的清理从「turn 落库后立即 `DEL`」改为 **「turn_end 置 60s TTL 自然过期」**，并在**新 turn 首事件 XADD 前 DEL 重建**，实现：
1. 消除「DEL 抢读」竞态（turn 收尾事件有充足读窗）；
2. 隔离已结束 turn 与新 turn（防 TTL 被 XADD 续期、防跨 turn 混流）。

---

## 模块结构

```
src/agent/provider/
└── stream_sink.rs          ← turn 边界感知：记录当前 turn；切 turn 前 DEL；turn_end 置 60s TTL
src/agent/
└── loop_engine.rs          ← 挂点语义不变（persist_step 后调 clear_current_turn；其内部由 DEL → 置 TTL）
```

---

## 核心定义

```rust
/// RedisStreamSink 内部新增：当前已发布的 turn 坐标（供切 turn 检测）
struct RedisStreamSink {
    // ...既有字段
    /// 上一次发布的 turn 坐标；None=尚未发布首个事件
    current_turn: tokio::sync::Mutex<Option<u64>>,
}

/// 事件发布统一入口（内部 XADD）。在 `emit` 组装好待发布事件后、逐个 XADD 前调用：
///
/// - 若事件携带的 turn 坐标 ≠ `current_turn`（且 current_turn 有值）→ 先 `turn_stream::del(cid)`
///   重建（清掉上一个 turn 的 60s 残留流），再写 run_meta/首个 XADD（会重建 key）
/// - 更新 `current_turn` 为本次 turn
async fn publish_translated(&self, ev: &AgentStreamEvent) -> anyhow::Result<()> {
    // ...既有事件翻译 + XADD 逻辑
    // 【新增，置于首个 XADD 前】turn 切换检测与旧流清理
    // （使用 event_turn 辅助解析 ev 的 turn 坐标）
}
```

---

## 调用关系

```
loop_engine.persist_step（每 turn 落库成功）
      │
      ▼
event_sink.clear_current_turn()        ← 语义变更：由 turn_stream::del() 改为 turn_stream::set_expire(cid, TURN_TTL_EXPIRE_SECS)
      │
      ▼
turn_stream::set_expire(pool, cid, 60)  ← 60s 自然过期（不再立即删）

loop_engine 下一轮 continue → agent 产出新 turn 事件
      │
      ▼
stream_sink.emit → publish_translated
      │  若 event_turn(ev) != current_turn（cur 有值）
      ▼
turn_stream::del(cid)                    ← 切 turn：DEL 清上一 turn 60s 残留流
      │
      ▼
turn_stream::xadd(...)                   ← 重建当前 turn 流（XADD auto-create）+ 更新 current_turn
```

---

## 设计要点

1. **`clear_current_turn` 由 DEL 改置 60s TTL**（[stream_sink.rs#L513-L516](file:///Users/rich/Workspace/Rust/fac-ai-rs/src/agent/provider/stream_sink.rs#L513-L516)）：保留「先落库、后收尾清流」的时序（ADR-049 决策 3 前提不变），仅把"删除"语义替换为"置短过期"。`persist_step` 挂点位置（[loop_engine.rs#L759-L762](file:///Users/rich/Workspace/Rust/fac-ai-rs/src/agent/loop_engine.rs#L759-L762)）**不改**。
2. **切 turn 检测放在首个 XADD 前**：以 `event_turn` 解析事件坐标，与 `current_turn` 比对。理由——turn 收尾是 `clear_current_turn`（置 60s），而真正把 60s 续回长值的风险来自**下一 turn 的第一个 XADD**；在该点前主动 `DEL`，即可在"旧 turn 已有 60s 读窗读走收尾"之后、安全清掉残留流，兼顾两者。
3. **`current_turn` 初值为 None**：首事件不发生 DEL（流本就该建），直接设为当前 turn。仅在 `None → 有值` 之后且坐标变化时才触发 DEL。
4. **会话收口（completed/error/暂停）仍走 DEL 全清**：`finalize_run_streams` 对应逻辑（含 RUN_FINISHED/RUN_ERROR 场景）不改，因为会话已停止、无需保留流（ApiContract 449 行「Redis 事件流由 TTL 兜底回收」语义保持）。
5. **极端并行兜底**：若某 turn 首个 XADD 与上一 turn 的 `set_expire` 并发，以「先 DEL 再 XADD」的时序保证当前流只含新 turn（Redis 命令原子性足够；gateway 读到旧 turn 残留属 60s 内已读走的边界，前端 reducer 幂等消化）。
6. **run_meta 生命周期不变**：turn 切换/置 TTL 均不触碰 `agent:runmeta:{cid}`，runId 跨 turn 保持一致（ADR-049 决策 5）。