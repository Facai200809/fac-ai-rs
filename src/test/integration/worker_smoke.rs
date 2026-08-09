//! Worker PG 队列集成测试（需 DB 连接，#[ignore] 默认跳过）。
//!
//! 参照 checkpoint_smoke.rs 模式——真实 PG 连接验证 claim/complete/fail 原子性。

// selfcheck:ignore-coverage — 集成测试需活体 PG + Redis，#[ignore] 默认跳过

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};

use crate::shared::config::loader::AppConfig;
use crate::shared::db::{connector, operator};
use crate::shared::models::agent::run_job;
use crate::shared::models::base;
use crate::worker::job;

/// 辅助：连接测试 DB（从 config.toml 读取）
async fn test_db() -> DatabaseConnection {
    let cfg = AppConfig::from_file("src/shared/config/config.toml").expect("加载配置失败");
    connector::connect(&cfg.database).await.expect("连接 DB 失败")
}

/// 辅助：插入一条 pending job（测试用最小字段集），返回 Model
async fn insert_test_job(db: &DatabaseConnection) -> run_job::Model {
    let active = run_job::ActiveModel {
        tenant_id: Set(1),
        conversation_id: Set(99999),
        user_id: Set(1),
        job_type: Set("run".into()),
        input_text: Set(Some("test input".into())),
        status: Set("pending".into()),
        ..Default::default()
    };
    operator::insert(db, active).await.expect("插入 job 失败")
}

/// 辅助：清理测试 job
async fn cleanup_job(db: &DatabaseConnection, job_id: i64) {
    let _ = run_job::Entity::delete_many()
        .filter(run_job::Column::Id.eq(job_id))
        .exec(db)
        .await;
}

#[tokio::test]
#[ignore]
async fn pg_job_claim_and_complete() {
    let db = test_db().await;
    let job = insert_test_job(&db).await;
    let job_id = job.id;

    // claim
    let claimed = job::claim_pending_job(&db).await.unwrap();
    assert!(claimed.is_some(), "应该 claim 到刚插入的 job");
    assert_eq!(claimed.unwrap().id, job_id);

    // 再次 claim → None（已 claimed）
    let again = job::claim_pending_job(&db).await.unwrap();
    assert!(again.is_none(), "已 claim 的 job 不应再次被 claim");

    // complete
    job::complete_job(&db, job_id).await.unwrap();

    // 验证
    let row = run_job::Entity::find_by_id(job_id).one(&db).await.unwrap();
    assert!(row.is_some());
    let row = row.unwrap();
    assert_eq!(row.status, "completed");
    assert!(row.completed_at.is_some());

    cleanup_job(&db, job_id).await;
}

#[tokio::test]
#[ignore]
async fn pg_job_fail() {
    let db = test_db().await;
    let job = insert_test_job(&db).await;
    let job_id = job.id;

    // 直接 fail（模拟 worker 执行出错）
    job::fail_job(&db, job_id, "test error message").await.unwrap();

    let row = run_job::Entity::find_by_id(job_id).one(&db).await.unwrap();
    assert!(row.is_some());
    let row = row.unwrap();
    assert_eq!(row.status, "failed");
    assert_eq!(row.error_message, Some("test error message".into()));

    cleanup_job(&db, job_id).await;
}

#[tokio::test]
#[ignore]
async fn pg_stale_recovery() {
    let db = test_db().await;

    // 插入一条 claimed job，claimed_at 设为很久以前（模拟僵尸）
    let old_ts = base::now_millis() - 3600 * 1000; // 1 小时前
    let active = run_job::ActiveModel {
        tenant_id: Set(1),
        conversation_id: Set(99999),
        user_id: Set(1),
        job_type: Set("run".into()),
        input_text: Set(Some("stale test".into())),
        status: Set("claimed".into()),
        claimed_at: Set(Some(old_ts)),
        ..Default::default()
    };
    let model = operator::insert(&db, active).await.expect("插入失败");
    let job_id = model.id;

    // 执行 stale 恢复
    let (jobs_reset, _) = job::reset_stale_state(&db).await.unwrap();
    assert!(jobs_reset >= 1, "应至少重置 1 个 stale job");

    // 验证 job 被 reset 为 failed
    let row = run_job::Entity::find_by_id(job_id).one(&db).await.unwrap();
    let row = row.unwrap();
    assert_eq!(row.status, "failed");
    assert_eq!(row.error_message, Some("worker 重启自动恢复".into()));

    cleanup_job(&db, job_id).await;
}
