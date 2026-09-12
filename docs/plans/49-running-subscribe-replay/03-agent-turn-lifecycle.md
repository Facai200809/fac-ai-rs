# 步骤 3：agent turn 生命周期挂点

> 文件：`src/agent/loop_engine.rs`（+ 视需要 `stream_sink.rs` 汇总清理）
> 依赖：[步骤 2](./02-agent-event-publish-xadd.md)

---

## 目标

为"未落盘单 turn 事件流"建立**生命周期**：turn start 建流（由步骤 2 首个 XADD 自然创建）、turn end（`persist_step` 落库）**之后**删除该 turn stream、会话停止（completed/error/暂停/中断）清理 stream + run_meta；并保证删除时点与"已落盘"单调对齐，避免误删未落盘增量。

---

## 模块结构

```
src/agent/
├── loop_engine.rs   ← 主循环：在 StepEnd checkpoint 落库后追加 turn_stream::del 挂点
├── provider/stream_sink.rs ← clear_run_meta 等在 run 结束时调用（可复用作清理汇总）
```

---

## 核心定义

```rust
// loop_engine.rs 主循环（run_inner）内，StepEnd 落库的既有边界处：
// 每个 turn 结束都会走到 persist_step（StepEnd checkpoint，已确认全路径覆盖）。
// 在此边界"落库之后"追加 Redis 清理：

async fn after_step_commit(&self, conversation_id: i64) -> anyhow::Result<()> {
    // 先已由 persist_step 完成 DB 落库（本步不触碰）
    // 再删本 turn 的未落盘事件流（该 turn 已落盘 → 不再属于"未落盘部分"）
    turn_stream::del(&self.pool, conversation_id).await
}

/// 会话收口（completed / error / 暂停 / 中断）时：完整清理
fn finalize_run_streams(conversation_id: i64, pool: &Pool) -> anyhow::Result<()> {
    turn_stream::del(pool, conversation_id)?;          // 清未落盘事件流
    turn_stream::del_run_meta(pool, conversation_id)?; // 清 runId 元数据
    Ok(())
}
```

**挂点位置示意**（伪代码，抽象主循环各收口分支）：

```
主循环 while ···:
    ...
    persist_step(CheckpointDelta{...})   // StepEnd 落库（既有，唯一 DB 写入口）
    after_step_commit(ctx).await          // 【新增】turn end 落库后删 turn stream
    ...
收口分支（completed / stopped / failed / waiting / budget）:
    persist_step(...)                     // 既有收口落库
    finalize_run_streams(...)             // 【新增】会话停止 → 清 stream + run_meta
```

---

## 调用关系

```
loop_engine（每 turn StepEnd）
      │ persist_step 落库
      ▼
after_step_commit ▸ turn_stream::del   （turn end：该 turn 已落盘，删未落盘流）

loop_engine（会话收口）
      │ persist_step 落库
      ▼
finalize_run_streams ▸ turn_stream::del + del_run_meta   （会话停止：全清）
```

---

## 设计要点

1. **"先落库后清流"保证不丢**：`after_step_commit` 必须挂在 `persist_step` **之后**（已确认每个 turn 都走 StepEnd 落库）。若反过来，未落库的最后增量会丢——这是整个 ADR-049 的健壮性前提。
2. **turn end 删流 = 未落盘区间的自然推进**：删掉的是"刚落盘的 turn"，新 turn 由后续 XADD 再建（步骤 2），故 Redis 任一时刻仅有"当前进行中、未落盘"事件——内存最小化。
3. **run_meta 与 stream 生命周期解耦**：run_meta 是 run 级（runId 跨 turn），只在会话真正收口清；turn end 不删 run_meta。避免每 turn 重写 runId。
4. **不违反 checkpoint 唯一入口红线**：`turn_stream::del` / `del_run_meta` 是 **Redis 写**，不属于 DB 写；挂点只借 `persist_step` 落库完成的时机，不动其事务。
5. **TTL 双保险**：即便个别异常分支未走到删流，步骤 1 的 TTL（10 分钟）兜底回收，防无限增长。
6. **担心误删竞态**：turn 切换瞬间（上 turn 刚删、下 turn 未写完首条）gateway（步骤 4）订阅可能读到"流不存在" → 仅补 RUN_STARTED 不重放，语义合法（见 ADR-049 决策 5）。