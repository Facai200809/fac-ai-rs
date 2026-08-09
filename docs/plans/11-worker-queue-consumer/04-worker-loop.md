# 步骤 4：Worker 主循环 + 并发 + 优雅退出

> 文件：`src/worker/mod.rs`
> 依赖：[步骤 2](./02-job-ops.md)（job.rs）+ [步骤 3](./03-stale-recovery.md)（stale 恢复）

---

## 目标

实现 Worker 主入口 `run()`：创建 tokio runtime → stale 恢复 → 轮询 PG 队列 → Semaphore 限并发 spawn task → SIGINT 优雅退出。

---

## 模块结构

```
src/worker/
├── mod.rs   ← run() + execute_job() + 主循环 + 信号处理
└── job.rs   ← 步骤 2-3 已实现
```

---

## 核心定义

### 入口函数

```rust
//! Worker 进程——PG 队列消费 + Agent 执行调度。
//!
//! 轮询 agent_run_jobs 表，claim pending job → 复用 AgentSession 执行 LoopEngine
//! → 通过 Redis pub/sub 自动发布 AG-UI 事件 → 标记 job 完成/失败。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sea_orm::DatabaseConnection;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::agent::loop_engine::LoopOutcome;
use crate::agent::repl::AgentSession;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::models::agent::run_job;
use crate::worker::job::{self, parse_resume_payload};

/// Worker 启动入口（同步签名，内部创建 tokio runtime）
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async_main(cfg))?;
    Ok(())
}

/// 异步主流程
async fn async_main(cfg: &AppConfig) -> anyhow::Result<()> {
    let db = connector::connect(&cfg.database).await?;

    // 1. Stale 恢复
    let (jobs, convs) = job::reset_stale_state(&db).await?;
    if jobs > 0 || convs > 0 {
        tracing::info!(jobs, convs, "stale 状态已重置");
    }

    // 2. 并发控制 + 优雅退出信号
    let semaphore = Arc::new(Semaphore::new(cfg.worker.max_concurrency));
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_notify = Arc::new(tokio::sync::Notify::new());

    // 3. 信号监听（后台任务）
    spawn_signal_handler(shutdown.clone(), shutdown_notify.clone());

    // 4. 主循环
    tracing::info!(
        concurrency = cfg.worker.max_concurrency,
        poll_interval = cfg.worker.poll_interval,
        "Worker 主循环启动"
    );

    let mut tasks: JoinSet<()> = JoinSet::new();
    let poll_interval = Duration::from_secs(cfg.worker.poll_interval);

    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }

        // 有空闲 permit 才尝试 claim（非阻塞 try_acquire）
        match Arc::clone(&semaphore).try_acquire_owned() {
            Ok(permit) => {
                if let Some(job_model) = job::claim_pending_job(&db).await? {
                    let cfg_c = cfg.clone();
                    let db_c = db.clone(); // Arc clone，零开销
                    tasks.spawn(async move {
                        let _permit = permit; // 持有 permit 直到 task 完成
                        execute_job(&cfg_c, &db_c, job_model).await;
                    });
                    continue; // 立即尝试下一个 job（不 sleep）
                } else {
                    drop(permit); // 无 job —— 释放 permit
                }
            }
            Err(_) => {
                // 并发已满 —— 等待空闲
            }
        }

        // 短暂 sleep（select 中监听 shutdown_notify，收到信号立即唤醒）
        tokio::select! {
            _ = tokio::time::sleep(poll_interval) => {}
            _ = shutdown_notify.notified() => {}
        }
    }

    // 5. 优雅退出——等待所有 in-flight task 完成
    let remaining = tasks.len();
    if remaining > 0 {
        tracing::info!(remaining, "等待 in-flight job 完成...");
    }
    while tasks.join_next().await.is_some() {}
    tracing::info!("Worker 已退出");
    Ok(())
}
```

### Job 执行函数

```rust
/// 执行单个 job（run 或 resume）
///
/// 根据 job_type 分派到 AgentSession.chat() 或 AgentSession.resume()。
/// LoopEngine 内部通过 RedisStreamSink 自动发布 AG-UI 事件，
/// gateway SSE bridge 消费后透传给前端。
///
/// `db` 从主循环传入（全局单例池的 Arc clone，零开销），用于标记 job 结果。
async fn execute_job(cfg: &AppConfig, db: &DatabaseConnection, job_model: run_job::Model) {
    let job_id = job_model.id;
    let conversation_id = job_model.conversation_id;

    tracing::info!(job_id, conversation_id, job_type = %job_model.job_type, "开始执行 job");

    let result = execute_job_inner(cfg, &job_model).await;

    match result {
        Ok(()) => {
            if let Err(e) = job::complete_job(&db, job_id).await {
                tracing::error!(job_id, error = %e, "标记 job completed 失败");
            }
            tracing::info!(job_id, "job 完成");
        }
        Err(e) => {
            let msg = format!("{e:#}");
            if let Err(e2) = job::fail_job(&db, job_id, &msg).await {
                tracing::error!(job_id, error = %e2, "标记 job failed 失败");
            }
            tracing::error!(job_id, error = %msg, "job 失败");
        }
    }
}

/// job 执行内联逻辑（分派 run / resume）
async fn execute_job_inner(
    cfg: &AppConfig,
    job_model: &run_job::Model,
) -> anyhow::Result<()> {
    let mut session = AgentSession::new_persistent(cfg, job_model.conversation_id).await?;

    match job_model.job_type.as_str() {
        "run" => {
            let input = job_model.input_text.as_deref().unwrap_or("");
            let outcome = session.chat(input).await?;
            handle_outcome(outcome);
        }
        "resume" => {
            let payload = job_model.resume_payload.as_ref()
                .ok_or_else(|| anyhow::anyhow!("resume job 缺少 resume_payload"))?;
            let decisions = parse_resume_payload(payload)?;
            let outcome = session.resume(&decisions).await?;
            handle_outcome(outcome);
        }
        other => anyhow::bail!("未知 job_type: {other}"),
    }
    Ok(())
}

/// 处理 LoopOutcome（仅日志，事件已由 RedisStreamSink 发布）
fn handle_outcome(outcome: LoopOutcome) {
    match outcome {
        LoopOutcome::Completed { .. } => tracing::info!("loop 完成"),
        LoopOutcome::BudgetExhausted { turns, cost_usd, .. } => {
            tracing::warn!(turns, cost_usd, "loop 预算耗尽");
        }
        LoopOutcome::Failed { reason, turns, .. } => {
            tracing::error!(reason = %reason, turns, "loop 失败");
        }
        LoopOutcome::Suspended { .. } => {
            tracing::info!("loop 挂起（等待用户决策）");
        }
    }
}
```

### 信号处理

```rust
/// 后台监听 SIGINT / SIGTERM，收到后设置 shutdown flag 并唤醒主循环
fn spawn_signal_handler(shutdown: Arc<AtomicBool>, notify: Arc<tokio::sync::Notify>) {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigint = signal(SignalKind::interrupt()).expect("注册 SIGINT 失败");
            let mut sigterm = signal(SignalKind::terminate()).expect("注册 SIGTERM 失败");
            tokio::select! {
                _ = sigint.recv() => tracing::info!("收到 SIGINT"),
                _ = sigterm.recv() => tracing::info!("收到 SIGTERM"),
            }
        }
        #[cfg(not(unix))]
        {
            tokio::signal::ctrl_c().await.ok();
            tracing::info!("收到 Ctrl-C");
        }
        shutdown.store(true, Ordering::Relaxed);
        notify.notify_one(); // 唤醒主循环 select 中的 sleep
    });
}
```

---

## 调用关系

```
cli/worker.rs
    └→ worker::run(cfg)
           └→ async_main(cfg)
                  ├→ connector::connect() → shared DB pool
                  ├→ job::reset_stale_state() → stale 恢复
                  ├→ spawn_signal_handler() → SIGINT/SIGTERM 监听
                  │
                  └→ 主循环 ──────────────────────────────────────────
                      │                                               │
                      ├── Semaphore::try_acquire_owned()               │
                      │       │                                       │
                      │   Ok(permit)                                  │
                      │       │                                       │
                      ├── job::claim_pending_job(db)                   │
                      │       │                                       │
                      │   Some(job)                                   │
                      │       │                                       │
                      ├── JoinSet::spawn(execute_job(cfg, db, job))   │
                      │       │                                       │
                      │       ├── AgentSession::new_persistent()       │
                      │       │       └→ LoopEngine + RedisStreamSink  │
                      │       │           └→ Redis PUBLISH (AG-UI)    │
                      │       │               └→ Gateway SSE 消费     │
                      │       │                                       │
                      │       └── job::complete_job(db) / fail_job(db)│
                      │                                               │
                      └── shutdown? ──→ break ──→ JoinSet join_all ──→ exit
```

---

## 设计要点

1. **Semaphore + try_acquire_owned 实现并发限制**：非阻塞获取 permit，有 permit 才 claim job。claim 成功后 spawn task 持有 permit（`_permit` guard），task 完成时自动释放。无需手动管理 permit 生命周期。

2. **JoinSet 追踪 in-flight task**：优雅退出时 `while tasks.join_next().await.is_some() {}` 等待所有 spawned task 完成。确保 SIGINT 后不丢 job（已 claimed 的 job 会执行完）。

3. **select + Notify 实现即时 shutdown 响应**：主循环 sleep 使用 `tokio::select!` 同时监听 `sleep(poll_interval)` 和 `shutdown_notify.notified()`。收到 SIGINT 时信号 handler 调用 `notify.notify_one()` 立即唤醒主循环，无需等待 poll_interval 超时。`AtomicBool` 用于循环条件判断，`Notify` 用于唤醒阻塞中的 select。

4. **execute_job 复用主循环 DB 连接**：`DatabaseConnection` 内部是 Arc 共享（connector.rs:22），`db.clone()` 零开销。从主循环传入而非重复调用 `connector::connect`，语义更清晰。

5. **AgentSession 的 chat() 自动标记 conversation 为 running**：`AgentSession::chat()` 内部 `ctx.update_status("running", 0, 0.0)` 已处理，worker 无需重复。

6. **run.rs 中的 `// selfcheck:ignore-println` 可移除**：实现后的 worker::run 全部使用 tracing 宏，不再有 println!。

7. **Suspended 是正常完成**：LoopEngine 挂起时 conversation.status 已置为 `waiting`（checkpoint），SSE bridge 收到 RUN_FINISHED 自动关闭流。job 标记为 `completed`（worker 的任务已完成，resume 是新的 job）。
