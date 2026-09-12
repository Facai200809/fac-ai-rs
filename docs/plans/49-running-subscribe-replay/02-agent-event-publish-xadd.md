# 步骤 2：agent 事件出口改 XADD + 写 run_meta

> 文件：`src/agent/provider/stream_sink.rs`
> 依赖：[步骤 1](./01-shared-redis-stream-primitives.md)（turn_stream 原语）

---

## 目标

把 agent 侧事件出口从 `PUBLISH` 改为 `XADD`（写入当前 turn stream），并在首轮 `StreamStart` 分配 runId 时写 run_meta，使事件在 Redis 中成为可事后读取的未落盘单 turn 事件流。

---

## 模块结构

```
src/agent/provider/
├── stream_sink.rs   ← 事件翻译 + 发布出口改造（PUBLISH → turn_stream::xadd）
```

（发布调用点原在 `publisher::publish`，本次替换为 `turn_stream::xadd`；不涉及新文件。）

---

## 核心定义

```rust
/// 事件落 Redis 的出口：每个 AG-UI envelope → xadd 进当前 turn stream
struct StreamSink {
    pool: deadpool_redis::Pool,
    conversation_id: i64,   // 本次 run 的会话（由当前 sink 构造注入）
    ...
}

impl StreamSink {
    /// 逐条推送：优先 XADD；失败仅 warn（bridge 尽力而为，不阻断 loop）
    async fn emit_envelope(&self, env: &AguiEnvelope) -> anyhow::Result<()> {
        let json = serde_json::to_string(env)?;
        let _ = turn_stream::xadd(&self.pool, self.conversation_id, &json).await;
        Ok(())
    }

    /// 翻译 + 落库事件的主入口（现 on_event 的包装）
    pub(crate) async fn on_event_with_persist(
        &mut self,
        meta: &EnvelopeMeta,
        event: &AgentStreamEvent,
    ) -> Vec<AguiEnvelope> {
        let envs = self.on_event(meta, event);        // 既有翻译逻辑（含 run_id 分配）
        for env in &envs {
            self.emit_envelope(env).await;            // XADD 进 turn stream
        }
        envs
    }

    /// StreamStart 分配 runId 后：写 run_meta（gateway 于流内缺失 RUN_STARTED 时作兜底取 runId）
    async fn write_run_meta(&self, run_id: &str) -> anyhow::Result<()> {
        turn_stream::set_run_meta(&self.pool, self.conversation_id,
            &RunMeta { run_id: run_id.to_string() }).await
    }

    /// RUN_FINISHED / 会话停止：删 run_meta
    async fn clear_run_meta(&self) -> anyhow::Result<()> {
        turn_stream::del_run_meta(&self.pool, self.conversation_id).await
    }
}
```

---

## 调用关系

```
AgentStreamEvent (loop_engine)
      │
      ▼
stream_sink.on_event(meta, event)      ──► 翻译为 Vec<AguiEnvelope>（含 RUN_STARTED，分配 run_id）
      │                                        │ write_run_meta(run_id)  当首条 RUN_STARTED
      ▼                                        ▼
stream_sink.emit_envelope(env)         ──► turn_stream::xadd ▸ Redis Stream
```

---

## 设计要点

1. **PUBLISH → XADD 是替换而非并存**：本次只改发布出口，不保留并发 pub/sub；channel 语义由 stream key 承接。gateway 侧（步骤 4）同步改为 XREAD，二者同源同 key。
2. **run_meta 写入时机 = 首条 RUN_STARTED 生成时**（`on_event` 内 `self.run_id` 刚分配）：保证 gateway 读 run_meta 拿到的 runId 与实时首条 `RUN_STARTED` 完全一致；后续 StreamStart（run 内 tool 循环首轮之外的轮次）被抑制，不重写。
3. **bridge 尽力而为**：XADD 失败只 `warn!`，不因 Redis 抖动中断 loop（与现 publish 的容错一致），避免桥接故障反向拖垮推理。
4. **不新增 wire type**：XADD 载荷即既有 `AguiEnvelope` JSON（AG-UI 事件原样），兼容 coding-rule §13。
5. **持久化红线不违反**：这里是 Redis 写（非 DB），且不触碰 `ConversationContext::checkpoint()` 唯一入口。