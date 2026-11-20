//! Worker 进程——PG 队列消费 + Agent 执行调度。
//!
//! 轮询 agent_run_jobs 表，claim pending job → 复用 AgentSession 执行 LoopEngine
//! → 通过 Redis pub/sub 自动发布 AG-UI 事件 → 标记 job 完成/失败。

// selfcheck:ignore-unwrap — 信号 handler 中 expect 为进程级致命错误（注册失败必须 panic）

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
use crate::worker::job::parse_resume_payload;

pub mod job;
pub mod kb_pipeline;
pub mod skill_import;

/// Worker 启动入口（同步签名，内部创建 tokio runtime）
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async_main(cfg))?;
    Ok(())
}

/// 异步主流程
async fn async_main(cfg: &AppConfig) -> anyhow::Result<()> {
    let db = connector::connect(&cfg.database).await?;

    // 1. Stale 恢复——重置上次崩溃遗留的僵尸 job / conversation
    let (jobs_reset, convs_reset) = job::reset_stale_state(&db).await?;
    if jobs_reset > 0 || convs_reset > 0 {
        tracing::info!(jobs_reset, convs_reset, "stale 状态已重置");
    }
    // kb 文档流水线：中间态崩溃恢复（ADR-064）
    let kb_reset = kb_pipeline::reset_stale_kb(&db).await?;
    if kb_reset > 0 {
        tracing::info!(documents = kb_reset, "kb 文档中间态已重置");
    }
    // skill 导入队列单独重置（独立表，不并入 agent_run_jobs 的 reset_stale_state）
    let skill_import_reset = skill_import::reset_stale_skill_import(&db).await?;
    if skill_import_reset > 0 {
        tracing::info!(skill_import_reset, "stale skill 导入 job 已重置");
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
                // 先试 run job，再试 skill 导入 job；命中即 spawn
                if let Some(job_model) = job::claim_pending_job(&db).await? {
                    let cfg_c = cfg.clone();
                    let db_c = db.clone(); // Arc clone，零开销
                    tasks.spawn(async move {
                        let _permit = permit; // 持有 permit 直到 task 完成
                        execute_job(&cfg_c, &db_c, job_model).await;
                    });
                    continue; // 立即尝试下一个 job（不 sleep）
                }
                if let Some(si_job) = skill_import::claim_pending_skill_import(&db).await? {
                    let cfg_c = cfg.clone();
                    let db_c = db.clone();
                    tasks.spawn(async move {
                        let _permit = permit;
                        skill_import::execute_skill_import(&cfg_c, &db_c, si_job).await;
                    });
                    continue;
                }
                if let Some(doc) = kb_pipeline::claim_pending_document(&db).await? {
                    let cfg_c = cfg.clone();
                    let db_c = db.clone();
                    tasks.spawn(async move {
                        let _permit = permit;
                        kb_pipeline::process_document(&cfg_c, &db_c, doc).await;
                    });
                    continue;
                }
                drop(permit); // 无 job —— 释放 permit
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
            if let Err(e) = job::complete_job(db, job_id).await {
                tracing::error!(job_id, error = %e, "标记 job completed 失败");
            }
            tracing::info!(job_id, "job 完成");
        }
        Err(e) => {
            let msg = format!("{e:#}");
            if let Err(e2) = job::fail_job(db, job_id, &msg).await {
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
            let payload = job_model
                .resume_payload
                .as_ref()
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
        LoopOutcome::BudgetExhausted { turns, cost_cny, .. } => {
            tracing::warn!(turns, cost_cny, "loop 预算耗尽");
        }
        LoopOutcome::Failed { reason, turns, .. } => {
            tracing::error!(reason = %reason, turns, "loop 失败");
        }
        LoopOutcome::Suspended { .. } => {
            tracing::info!("loop 挂起（等待用户决策）");
        }
        // 协作式停止（ADR-025）：停止是正常收口——job 由执行器统一标记 completed
        // （execute_job 的 Ok 分支），无需新增 job 状态或失败分支
        LoopOutcome::Stopped { .. } => {
            tracing::info!("loop 被用户停止（协作式收口）");
        }
    }
}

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
