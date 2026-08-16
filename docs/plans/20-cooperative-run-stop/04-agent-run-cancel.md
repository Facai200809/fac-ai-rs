# 步骤 4：Agent RunCancel 协调器

> 文件：`src/agent/cancel.rs`（新增）、`src/agent/mod.rs`（登记 `pub mod cancel;`）
> 依赖：[步骤 1](./01-shared-cancel-primitives.md)（consume_cancel_flag / cancel_flag_exists / clear_cancel_flag / cancel_key）

---

## 目标

实现 ADR-025 决策 2 的 chunk 级取消注入机制：进程内取消令牌（`Arc<AtomicBool>`）+ Redis 标志观察 watcher（由 worker/agent 侧观察 Redis 标志后置位令牌），并封装 run 入口原子消费与收口删除。令牌置位覆盖 run 全周期（含入口之后新到达的 stop），供轮头 / 推理后 / chunk 三级安全点检查（步骤 5/6）。

---

## 模块结构

```
src/agent/
├── mod.rs       ← 登记：pub mod cancel;
├── cancel.rs    ← 新增：RunCancel + WatchGuard
├── loop_engine.rs ← 复用（步骤 5 注入 cancel）
└── repl.rs      ← 复用（步骤 5 装配 / 挂 watcher）
```

---

## 核心定义

```rust
// src/agent/cancel.rs
//! 协作式停止协调器（ADR-025 决策 2）——取消令牌 + Redis 观察 watcher。
//!
//! 信号链路：Redis 标志 agent:cancel:{id}（gateway stop 写入）
//!   → watcher 轮询探测（EXISTS）→ 置位进程内令牌（Arc<AtomicBool>）
//!   → LoopEngine 轮头 / 推理后 / Provider chunk 三级安全点检查令牌。
//! 令牌只置位不清零（一次 run 生命周期内单向）；run 结束由 WatchGuard Drop 中止 watcher。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use deadpool_redis::Pool;

/// watcher 轮询间隔（毫秒）——决定 chunk 级中断的响应延迟（500ms ≤ 秒级目标）
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// run 取消协调器（每 run 一份；持久化模式装配，纯内存模式为 None）
pub struct RunCancel {
    /// Redis 连接池（复用 RedisStreamSink 同池，agent → shared::redis 合法方向）
    pool: Pool,
    /// 会话 ID（取消标志 key 路由）
    conversation_id: i64,
    /// 进程内取消令牌（watcher 置位；安全点检查）
    token: Arc<AtomicBool>,
}

impl RunCancel {
    /// 构造协调器（令牌初始未置位）
    pub fn new(pool: Pool, conversation_id: i64) -> Self { ... }

    /// 令牌引用（供 LoopEngine / Provider 检查）
    pub fn token(&self) -> Arc<AtomicBool> { ... }

    /// 当前是否已请求停止（轮头 / 推理后安全点用）
    pub fn is_requested(&self) -> bool { ... }

    /// run 入口原子消费（决策 5：判定 + 清除合一）
    ///
    /// 命中（GETDEL 返回 true）→ 入口即停；未命中 → 正常执行。
    /// Redis 故障 → Err；调用方按「无标志」fail-open（run 不受影响继续）。
    pub async fn consume_entry(&self) -> anyhow::Result<bool> { ... }

    /// 收口删除（卫生性清理，决策 5）：run 正常收口路径统一 DEL
    ///
    /// best-effort：失败仅 warn 日志（TTL 兜底）。
    pub async fn cleanup(&self) -> anyhow::Result<()> { ... }

    /// 启动 watcher（轮询 Redis 标志 → 置位令牌）
    ///
    /// 返回 WatchGuard：Drop 时中止 watcher 任务（run 结束自动停）。
    /// watcher 覆盖 run 全周期——入口之后新到达的 stop 亦被观察并置位。
    pub fn spawn_watcher(self: &Arc<Self>) -> WatchGuard { ... }
}

/// watcher 生命周期守卫（RAII 中止）
pub struct WatchGuard {
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        // abort watcher 任务（run 结束）
        self.handle.abort();
    }
}
```

watcher 任务内部循环（伪代码骨架，实现归编码阶段）：

```rust
async fn watch_loop(cancel: Arc<RunCancel>) {
    loop {
        match cancel_flag_exists(&cancel.pool, cancel.conversation_id).await {
            Ok(true) => cancel.token.store(true, Ordering::Relaxed), // 置位
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "取消标志探测失败（watcher 继续轮询）"),
        }
        tokio::time::sleep(CANCEL_POLL_INTERVAL).await;
    }
}
```

---

## 调用关系

```
POST /chat/stop ──SET──► Redis agent:cancel:{id}
                              ▲
                              │ EXISTS 轮询（每 500ms）
                    ┌─────────┴─────────┐
                    │ RunCancel watcher │（步骤 5 由 AgentSession 在 run 前 spawn）
                    └─────────┬─────────┘
                              │ token.store(true)
                              ▼
                  Arc<AtomicBool> 令牌
                    ├─► LoopEngine 轮头检查（步骤 5）
                    ├─► LoopEngine 推理后检查（步骤 5）
                    └─► GenaiProvider chunk 检查（步骤 6）

run 入口：RunCancel.consume_entry() ──GETDEL──► Redis（判定+清除合一，决策 5）
run 收口：RunCancel.cleanup() ──DEL──► Redis（卫生性）
```

---

## 设计要点

1. **令牌为何必须由 watcher 置位而非安全点直查 Redis**：chunk 级安全点在 LLM 流式消费循环内、每 chunk 执行——直查 Redis 的往返开销不可接受（千级 chunk × 每 chunk 一次 GET）；令牌是进程内 `AtomicBool` 读，纳秒级。watcher 以 500ms 间隔观察 Redis 标志并置位令牌，chunk 检查只读令牌——「秒级中断」目标（ADR-025 决策 2）由 500ms 轮询间隔保证，代价为一次订阅式轮询任务。
2. **令牌单向置位、不清零**：一次 run 生命周期内「停止意图」不可撤销——若允许清除，将引入「停止后又撤销」的竞态复杂度；而误停止的代价（run 提前收口）远低于撤销语义的正确性成本。watcher 由 `WatchGuard` 在 run 结束（含异常/panic 路径）时 RAII 中止，令牌随 `RunCancel` 实例销毁，不存在跨 run 残留。
3. **入口消费与 watcher 的职责分界**：入口 `consume_entry`（GETDEL）是决策 5 的「判定 + 清除合一」——pending/claimed 窗口闭合的关键，且**只有入口消费会删除 key**；watcher 只探测（EXISTS）不删除，保持「入口 DEL 消费的对象必为本次入队之后写入的合法停止标志」论断（决策 5）不受 watcher 干扰。二者时序竞态安全：watcher 先置位 + 入口后消费命中 → 入口即停；入口先消费未命中 + 后续 stop 写入 → watcher 500ms 内置位 → 下一安全点停。
4. **失败语义（对齐决策 1/负面后果）**：watcher 探测失败仅 warn 并继续轮询（Redis 抖动不中断）；`consume_entry` 失败由调用方 fail-open（run 继续，符合「Redis 故障时 run 不受影响继续」）；`cleanup` 失败仅 warn（TTL 兜底）。与 gateway 侧「set_cancel_flag 失败 → 5xx」的写入侧严格语义刻意不对称。
5. **复用优先与归属**：`RunCancel` 归 `agent/`（应用层）而非 `shared/`——它是「进程内令牌 + 观察者」的运行时协调机制，不是通用 Redis 原语（原语已在步骤 1 放 `shared/redis/cancel.rs`），遵循「跨层共享领域类型放 shared，纯运行时接口留应用层」原则（ADR-008 同款分层）。Redis 池复用 `connector::create_pool` 全局缓存（AgentSession 已为 sink 建池，零新增连接）。
6. **纯内存模式不装配**：`RunCancel` 仅在持久化模式（`AgentSession::new_persistent`）创建；纯内存模式 `cancel = None`，安全点检查全部短路为 false——不引入分支裁剪，两模式同一套 LoopEngine 代码（agent-contract §2 双模式保证）。
7. **轮询间隔用常量而非配置**：500ms 命中「秒级中断」目标且避免配置三处同步；如需调优后续可升级为配置字段（与步骤 1 TTL 常量同一理由）。
