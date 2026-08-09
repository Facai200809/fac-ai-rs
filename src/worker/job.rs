//! Worker PG 队列操作——claim / complete / fail + resume payload 解析 + stale 恢复。
//!
//! 对应契约：spec/api-contract.md §5（Worker 消费行为）、spec/database-contract.md（agent_run_jobs）。

use sea_orm::entity::prelude::*;
use sea_orm::{ConnectionTrait, DatabaseConnection, Statement};

use crate::agent::{ResumeAction, ResumeDecision, ResumeMode};
use crate::shared::models::agent::run_job;
use crate::shared::models::base;
use crate::shared::schema::agui::ResumeEntry;

// ════════════════════════════════════════════════════════════════
// PG 队列操作
// ════════════════════════════════════════════════════════════════

/// 原子 claim 一条 pending job（FOR UPDATE SKIP LOCKED）
///
/// 多 worker 实例安全：SKIP LOCKED 跳过已被其他 worker 锁定的行。
/// claim 成功后 status → 'claimed'，claimed_at → now_millis。
pub async fn claim_pending_job(db: &DatabaseConnection) -> anyhow::Result<Option<run_job::Model>> {
    let now = base::now_millis();
    let sql = r#"
        UPDATE agent_run_jobs
        SET status = 'claimed', claimed_at = $1, updated_at = $1
        WHERE id = (
            SELECT id FROM agent_run_jobs
            WHERE status = 'pending' AND deleted_at IS NULL
            ORDER BY created_at ASC
            LIMIT 1 FOR UPDATE SKIP LOCKED
        )
        RETURNING *
    "#;
    let stmt = Statement::from_sql_and_values(
        db.get_database_backend(),
        sql,
        [now.into()],
    );
    let result = db.query_one_raw(stmt).await?;
    match result {
        Some(row) => {
            let model: run_job::Model = sea_orm::FromQueryResult::from_query_result(&row, "")?;
            tracing::info!(job_id = model.id, conversation_id = model.conversation_id, "已 claim job");
            Ok(Some(model))
        }
        None => Ok(None),
    }
}

/// 标记 job 完成
pub async fn complete_job(db: &DatabaseConnection, job_id: i64) -> anyhow::Result<()> {
    let now = base::now_millis();
    run_job::Entity::update_many()
        .col_expr(run_job::Column::Status, Expr::value("completed"))
        .col_expr(run_job::Column::CompletedAt, Expr::value(now))
        .col_expr(run_job::Column::UpdatedAt, Expr::value(now))
        .filter(run_job::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}

/// 标记 job 失败
pub async fn fail_job(
    db: &DatabaseConnection,
    job_id: i64,
    error_message: &str,
) -> anyhow::Result<()> {
    let now = base::now_millis();
    run_job::Entity::update_many()
        .col_expr(run_job::Column::Status, Expr::value("failed"))
        .col_expr(run_job::Column::ErrorMessage, Expr::value(error_message))
        .col_expr(run_job::Column::UpdatedAt, Expr::value(now))
        .filter(run_job::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}

// ════════════════════════════════════════════════════════════════
// Stale 恢复
// ════════════════════════════════════════════════════════════════

/// stale 判定阈值（秒）——超过此时长的 running/claimed 视为僵尸
const STALE_THRESHOLD_SECS: i64 = 1800; // 30 分钟

/// 启动时重置 stale 状态
///
/// 做两件事：
/// 1. 将 status='claimed' 且 claimed_at < (now - 1800s) 的 job 标记为 failed
/// 2. 将 status='running' 且 updated_at < (now - 1800s) 的 conversation 重置为 'active'
///
/// 返回重置的记录数（jobs, conversations）。
pub async fn reset_stale_state(db: &DatabaseConnection) -> anyhow::Result<(u64, u64)> {
    let cutoff = base::now_millis() - STALE_THRESHOLD_SECS * 1000;

    // 1. stale claimed jobs → failed
    let stale_jobs = run_job::Entity::update_many()
        .col_expr(run_job::Column::Status, Expr::value("failed"))
        .col_expr(
            run_job::Column::ErrorMessage,
            Expr::value("worker 重启自动恢复"),
        )
        .filter(run_job::Column::Status.eq("claimed"))
        .filter(run_job::Column::ClaimedAt.lt(cutoff))
        .filter(run_job::Column::DeletedAt.is_null())
        .exec(db)
        .await?;
    let jobs_reset = stale_jobs.rows_affected;

    // 2. stale running conversations → active
    use crate::shared::models::chat::conversation;
    let stale_convs = conversation::Entity::update_many()
        .col_expr(conversation::Column::Status, Expr::value("active"))
        .filter(conversation::Column::Status.eq("running"))
        .filter(conversation::Column::UpdatedAt.lt(cutoff))
        .filter(conversation::Column::DeletedAt.is_null())
        .exec(db)
        .await?;
    let convs_reset = stale_convs.rows_affected;

    Ok((jobs_reset, convs_reset))
}

// ════════════════════════════════════════════════════════════════
// Resume Payload 解析（纯函数）
// ════════════════════════════════════════════════════════════════

/// 将 AG-UI ResumeEntry 列表转换为 agent ResumeDecision 列表
///
/// 映射规则：
/// - interrupt_id → tool_use_id
/// - status == "resolved" → ResumeAction::Resume
/// - status == "cancelled" → ResumeAction::Cancel
/// - 其他 status → 默认 Resume（容错）
/// - mode 固定 UseResult（用户决策注入工具结果）
/// - payload → value（原样传递）
pub fn parse_resume_payload(payload: &serde_json::Value) -> anyhow::Result<Vec<ResumeDecision>> {
    let entries: Vec<ResumeEntry> = serde_json::from_value(payload.clone())?;
    Ok(entries.iter().map(map_resume_entry).collect())
}

/// ResumeEntry → ResumeDecision 单条转换（内部辅助）
fn map_resume_entry(entry: &ResumeEntry) -> ResumeDecision {
    let action = match entry.status.as_str() {
        "resolved" => ResumeAction::Resume,
        "cancelled" => ResumeAction::Cancel,
        _ => ResumeAction::Resume, // 未知 status 默认 Resume（容错）
    };
    ResumeDecision {
        tool_use_id: entry.interrupt_id.clone(),
        action,
        mode: ResumeMode::UseResult,
        value: entry.payload.clone(),
    }
}
