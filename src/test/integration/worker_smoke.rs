//! Worker PG 队列集成测试（需 DB 连接，#[ignore] 默认跳过）。
//!
//! 参照 checkpoint_smoke.rs 模式——真实 PG 连接验证 claim/complete/fail 原子性。

// selfcheck:ignore-coverage — 集成测试需活体 PG + Redis，#[ignore] 默认跳过

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};

use crate::agent::repl::{AgentMode, AgentSession};
use crate::shared::config::loader::AppConfig;
use crate::shared::db::{connector, operator};
use crate::shared::models::agent::{agent_def, agent_skill, agent_skill_binding, run_job};
use crate::shared::models::base;
use crate::shared::models::chat::conversation;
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

// ════════════════════════════════════════════════════════════════
// worker 绑定 agent 装配 e2e（ADR-032）
//
// worker 经 `AgentSession::new_persistent`（execute_job_inner 复用）装配会话，
// 本用例验证「按会话绑定 agent」的能力面是否真实落地：
//   - 绑定 agent：model 覆盖 + 预算覆盖 + skill 物化进沙箱 + SkillManager 注册
//   - 未绑定：回退租户默认预算、不物化 agent skill（防分叉复发）
// ════════════════════════════════════════════════════════════════

/// 建独立临时目录（进程号 + 计数器防冲突），调用方负责清理
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "facai-worker-e2e-{tag}-{}-{}",
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 构造一个含 SKILL.md + 捆绑脚本的 skill 原主目录（base_dir 直接指向它）
fn make_skill(base: &Path, name: &str) {
    std::fs::create_dir_all(base.join("scripts")).unwrap();
    std::fs::write(base.join("SKILL.md"), format!("# {name}\n测试技能")).unwrap();
    std::fs::write(base.join("scripts").join("aggregate.ts"), "export {}").unwrap();
}

async fn cleanup_conversation(db: &DatabaseConnection, id: i64) {
    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(id))
        .exec(db)
        .await;
}

async fn cleanup_agent_bindings(db: &DatabaseConnection, agent_id: i64) {
    let _ = agent_skill_binding::Entity::delete_many()
        .filter(agent_skill_binding::Column::AgentId.eq(agent_id))
        .exec(db)
        .await;
}

async fn cleanup_agent_skill(db: &DatabaseConnection, id: i64) {
    let _ = agent_skill::Entity::delete_many()
        .filter(agent_skill::Column::Id.eq(id))
        .exec(db)
        .await;
}

async fn cleanup_agent(db: &DatabaseConnection, id: i64) {
    let _ = agent_def::Entity::delete_many()
        .filter(agent_def::Column::Id.eq(id))
        .exec(db)
        .await;
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn worker_绑定agent的run_装配其skill与模型预算() {
    let cfg = AppConfig::from_file("src/shared/config/config.toml").expect("加载配置失败");
    let db = test_db().await;

    // 0) 临时 skill 原主目录（materialize 到会话沙箱）
    let skill_root = temp_dir("bound-skill");
    make_skill(&skill_root, "data-analysis");
    let tenant = 1;
    let user = 1;

    // 1) agent_def：非默认 model + 非默认预算，验证 resolver 装配覆盖
    let agent = operator::insert(
        &db,
        agent_def::ActiveModel {
            tenant_id: Set(tenant),
            owner_user_id: Set(user),
            name: Set("材料分析员".into()),
            description: Set("worker 绑定装配测试".into()),
            system_prompt: Set("你是材料分析专家".into()),
            model: Set("bound-model-7".into()),
            max_turns: Set(13),
            max_cost_usd: Set(3.5),
            enabled: Set(true),
            ..Default::default()
        },
    )
    .await
    .expect("插入 agent_def 失败");
    let agent_id = agent.id;

    // 2) agent_skills（base_dir 指向磁盘临时目录）
    let skill = operator::insert(
        &db,
        agent_skill::ActiveModel {
            tenant_id: Set(tenant),
            name: Set("data-analysis".into()),
            description: Set("测试技能".into()),
            base_dir: Set(skill_root.to_string_lossy().into_owned()),
            source: Set("builtin".into()),
            trust_level: Set("high".into()),
            version: Set("1.0.0".into()),
            author: Set("tester".into()),
            enabled: Set(true),
            owner_user_id: Set(user),
            visibility: Set("tenant".into()),
            ..Default::default()
        },
    )
    .await
    .expect("插入 agent_skills 失败");
    let skill_id = skill.id;

    // 3) agent_skill_binding（agent → skill）
    operator::insert(
        &db,
        agent_skill_binding::ActiveModel {
            tenant_id: Set(tenant),
            agent_id: Set(agent_id),
            skill_id: Set(skill_id),
            ..Default::default()
        },
    )
    .await
    .expect("插入 binding 失败");

    // 4) 绑定 agent 的 conversation：conversation.model 应被绑定 agent.model 覆盖
    let conv = operator::insert(
        &db,
        conversation::ActiveModel {
            tenant_id: Set(tenant),
            user_id: Set(user),
            title: Set("绑定测试".into()),
            model: Set("conversation-model-x".into()),
            system_prompt: Set(Some("无关".into())),
            status: Set("idle".into()),
            max_turns: Set(0),
            max_cost_usd: Set(0.0),
            total_turns: Set(0),
            total_cost_usd: Set(0.0),
            artifact_paths: Set(vec![]),
            agent_id: Set(Some(agent_id)),
            ..Default::default()
        },
    )
    .await
    .expect("插入 conversation 失败");
    let conv_id = conv.id;

    // 5) worker 装配路径（execute_job_inner 复用 AgentSession::new_persistent）
    let session = AgentSession::new_persistent(&cfg, conv_id)
        .await
        .expect("worker 绑定装配失败");

    // 断言 A：持久化模式
    assert_eq!(
        session.mode(),
        AgentMode::Persistent { conversation_id: conv_id },
        "绑定会话应为持久化模式"
    );
    // 断言 B：agent 预算覆盖在 resolver 下发（非 cfg.agent 默认、非 conversation 默认）
    assert_eq!(session.budget().max_turns, 13, "agent 的 max_turns 应生效");
    assert_eq!(
        session.budget().max_cost_usd, 3.5,
        "agent 的 max_cost_usd 应生效"
    );
    // 断言 C：绑定 skill 已物化进会话沙箱（worker 按会话绑定 agent 的决定性信号）
    let mat_skill = session
        .workspace()
        .join(".agents")
        .join("skills")
        .join("data-analysis")
        .join("SKILL.md");
    assert!(
        mat_skill.exists(),
        "绑定 skill 应在会话沙箱物化：{}",
        mat_skill.display()
    );
    // 断言 D：SkillManager 已注册 activate_skill（skill_enable 开启时）
    if cfg.agent.skill_enable {
        let names: Vec<String> = session
            .tool_entries()
            .iter()
            .map(|(n, _, _)| n.clone())
            .collect();
        assert!(
            names.iter().any(|n| n == "activate_skill"),
            "应注册 activate_skill，实际：{names:?}"
        );
    }

    // 清理
    cleanup_conversation(&db, conv_id).await;
    cleanup_agent_bindings(&db, agent_id).await;
    cleanup_agent_skill(&db, skill_id).await;
    cleanup_agent(&db, agent_id).await;
    let _ = std::fs::remove_dir_all(&skill_root);
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn worker_未绑定agent的run_回退默认装配且不物化agent_skill() {
    let cfg = AppConfig::from_file("src/shared/config/config.toml").expect("加载配置失败");
    let db = test_db().await;

    // 未绑定：conversation.agent_id = None
    let conv = operator::insert(
        &db,
        conversation::ActiveModel {
            tenant_id: Set(1),
            user_id: Set(1),
            title: Set("未绑定".into()),
            model: Set("conversation-model".into()),
            system_prompt: Set(None),
            status: Set("idle".into()),
            max_turns: Set(0),
            max_cost_usd: Set(0.0),
            total_turns: Set(0),
            total_cost_usd: Set(0.0),
            artifact_paths: Set(vec![]),
            agent_id: Set(None),
            ..Default::default()
        },
    )
    .await
    .expect("插入 conversation 失败");
    let conv_id = conv.id;

    let session = AgentSession::new_persistent(&cfg, conv_id)
        .await
        .expect("未绑定装配失败");
    assert_eq!(
        session.mode(),
        AgentMode::Persistent { conversation_id: conv_id }
    );
    // 未绑定：预算回退 cfg.agent 默认（而非任何 agent 数据）
    assert_eq!(session.budget().max_turns, cfg.agent.max_turns);
    // 未绑定：不物化 agent skill 目录（保持现状 tenant 全量装配，防分叉）
    let bound_skills = session.workspace().join(".agents").join("skills");
    assert!(
        !bound_skills.exists(),
        "未绑定不应产生 agent 沙箱技能目录：{}",
        bound_skills.display()
    );

    cleanup_conversation(&db, conv_id).await;
}
