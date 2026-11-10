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
use crate::shared::models::llm::{llm_model, llm_provider};
use crate::worker::job;

/// 辅助：连接测试 DB（从 config.toml 读取）
async fn test_db() -> DatabaseConnection {
    let cfg = AppConfig::from_file("src/shared/config/config.toml").expect("加载配置失败");
    // 必须显式初始化雪花（幂等：底层是 OnceLock，只认首次调用）。
    // 缺这一步时 `next_id()` 恒返回 0（`ID_GEN.get()` 为 None → `unwrap_or(0)`），
    // 所有 insert 都会拿到 id=0：本套件原实现每张表只插一行、且各自收尾清理，故一直没暴露；
    // 一旦同一张表连插两行（如新增的 LLM 夹具）就撞主键。
    // 同时这也消除了「本套件单独运行（`--ignored` 只筛它）与全量运行行为不一致」的顺序依赖——
    // 全量运行时恰好有别的套件先初始化了雪花，单独运行时没有。
    base::init_snowflake(1, 1);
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

// ════════════════════════════════════════════════════════════════
// LLM 夹具（装配期端点解析的前提）
// ════════════════════════════════════════════════════════════════

/// 夹具模型 / provider 的名称前缀（`id` 由雪花分配，故按名定位——见 `database-contract.md` §1
/// 「调用方构造 ActiveModel 时 MUST NOT 手动设置 id」，测试夹具同样遵守）。
const FIXTURE_MODEL_PREFIX: &str = "worker-smoke-model";

/// 夹具：幂等铺一条可供装配的 LLM 模型（含其 provider），返回其实际雪花 `id`。
///
/// # 为什么需要它
/// 本套件两条装配用例**不调用真实 LLM**，但 `AgentSession::new_persistent` 在**装配期**就要把
/// resolver 选定的 `model_id` 解析成端点（`resolve_llm_endpoint`：查 `llm_models` ⋈ `llm_providers`
/// 并用 `[llm] private-key-pem` 解密 api-key）。会话 / agent 若指向一个不存在的 `model_id`，
/// 装配即失败——失败原因与业务断言（预算覆盖 / skill 物化）无关，属夹具缺失而非被测逻辑缺陷。
/// 原实现硬编码 `1001 / 1002 / 1003`，隐含依赖外部库里恰好存在这几行，故会随环境漂移而红。
///
/// # 密文怎么来
/// 用配置 `[llm] public-key-pem` **现场加密**占位 api-key，与运行时的私钥解密对称；
/// 不硬编码密文、不直读密钥，避免与配置里的密钥对漂移。
///
/// # 幂等性
/// 先物理删除同名的旧 model / provider 再重建（`id` 会变，故调用方只吃返回值、不缓存 id）。
/// `tag` 区分同套件内的多条夹具——需要「两个不同的 model_id」来维持「agent 覆盖 conversation」
/// 的原始装配前提时用。
async fn ensure_llm_fixture(db: &DatabaseConnection, cfg: &AppConfig, tag: &str) -> i64 {
    let pub_pem = cfg
        .llm
        .as_ref()
        .and_then(|k| k.public_key_pem.as_deref())
        .expect("夹具需要配置 [llm] public-key-pem（与运行时私钥成对）");
    let model_name = format!("{FIXTURE_MODEL_PREFIX}-{tag}");
    let provider_name = format!("{FIXTURE_MODEL_PREFIX}-{tag}-provider");

    let _ = llm_model::Entity::delete_many()
        .filter(llm_model::Column::ModelName.eq(model_name.clone()))
        .exec(db)
        .await;
    let _ = llm_provider::Entity::delete_many()
        .filter(llm_provider::Column::Name.eq(provider_name.clone()))
        .exec(db)
        .await;

    let ciphertext = crate::shared::auth::rsa_encrypt_public("sk-worker-smoke", pub_pem)
        .expect("加密夹具 api-key 失败");
    let provider = llm_provider::ActiveModel {
        tenant_id: Set(1),
        name: Set(provider_name),
        // 不可达占位端点：两条用例都在装配期完成断言、不发请求；
        // 万一语义回归导致真发请求，也应快速失败而非静默挂住。
        base_url: Set("http://127.0.0.1:9/v1".into()),
        provider: Set("openai".into()),
        api_key_ciphertext: Set(ciphertext),
        ..Default::default()
    };
    let provider_model = operator::insert(db, provider)
        .await
        .expect("插入夹具 provider 失败");

    let model = llm_model::ActiveModel {
        tenant_id: Set(1),
        model_name: Set(model_name),
        provider_id: Set(provider_model.id),
        // 不设 is_default：夹具不应改变全局默认兜底模型（那会影响其他套件与会话）。
        is_default: Set(false),
        ..Default::default()
    };
    operator::insert(db, model)
        .await
        .expect("插入夹具 model 失败")
        .id
}

/// 清理本套件铺的全部夹具行（先删 model 再删 provider，避免留下悬挂引用）。
async fn cleanup_llm_fixtures(db: &DatabaseConnection) {
    let _ = llm_model::Entity::delete_many()
        .filter(llm_model::Column::ModelName.starts_with(FIXTURE_MODEL_PREFIX))
        .exec(db)
        .await;
    let _ = llm_provider::Entity::delete_many()
        .filter(llm_provider::Column::Name.starts_with(FIXTURE_MODEL_PREFIX))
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

/// 幂等前置：清掉上次中断留下的同名 `agent_def` / `agent_skill`（含其 binding）。
///
/// 用例末尾的清理只在**跑完**时执行——装配失败会中断并留下残留，下次运行即撞
/// `uk_agent_defs_name`（本套件确实曾在装配失败后遗留 `材料分析员`）。
/// 与 LLM 夹具同理：夹具必须**幂等**，否则一次失败会污染后续每一次运行。
async fn purge_stale_bound_fixture(
    db: &DatabaseConnection,
    tenant: i64,
    agent_name: &str,
    skill_name: &str,
) {
    // 先按 skill 名清 binding + skill（binding 持有 skill_id，须先于 skill 删除）
    if let Ok(rows) = agent_skill::Entity::find()
        .filter(agent_skill::Column::TenantId.eq(tenant))
        .filter(agent_skill::Column::Name.eq(skill_name))
        .all(db)
        .await
    {
        for s in rows {
            let _ = agent_skill_binding::Entity::delete_many()
                .filter(agent_skill_binding::Column::SkillId.eq(s.id))
                .exec(db)
                .await;
            cleanup_agent_skill(db, s.id).await;
        }
    }
    // 再按 agent 名清 binding + agent
    if let Ok(rows) = agent_def::Entity::find()
        .filter(agent_def::Column::TenantId.eq(tenant))
        .filter(agent_def::Column::Name.eq(agent_name))
        .all(db)
        .await
    {
        for a in rows {
            cleanup_agent_bindings(db, a.id).await;
            cleanup_agent(db, a.id).await;
        }
    }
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

    // 0b) LLM 夹具：agent.model 与 conversation.model 各指一条**真实存在**的夹具行
    //     （两条都铺，维持「agent 覆盖 conversation」的原始装配前提；不依赖外部库里的固定 id）
    let agent_model_id = ensure_llm_fixture(&db, &cfg, "bound-agent").await;
    let conv_model_id = ensure_llm_fixture(&db, &cfg, "bound-conv").await;

    // 0c) 幂等前置：清掉上次中断留下的同名 agent_def / agent_skill（见 purge_stale_bound_fixture）
    purge_stale_bound_fixture(&db, tenant, "材料分析员", "data-analysis").await;

    // 1) agent_def：非默认 model + 非默认预算，验证 resolver 装配覆盖
    let agent = operator::insert(
        &db,
        agent_def::ActiveModel {
            tenant_id: Set(tenant),
            owner_user_id: Set(user),
            name: Set("材料分析员".into()),
            description: Set("worker 绑定装配测试".into()),
            system_prompt: Set("你是材料分析专家".into()),
            model_id: Set(agent_model_id),
            max_turns: Set(13),
            max_cost_cny: Set(3.5),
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
            model_id: Set(Some(conv_model_id)),
            system_prompt: Set(Some("无关".into())),
            status: Set("idle".into()),
            max_turns: Set(0),
            max_cost_cny: Set(0.0),
            total_turns: Set(0),
            total_cost_cny: Set(0.0),
            artifacts: Set(serde_json::json!([])),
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
        session.budget().max_cost_cny, 3.5,
        "agent 的 max_cost_cny 应生效"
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
    cleanup_llm_fixtures(&db).await;
    let _ = std::fs::remove_dir_all(&skill_root);
}

#[tokio::test]
#[ignore = "需要活体 PostgreSQL + Redis，手动运行（表需已迁移）"]
async fn worker_未绑定agent的run_回退默认装配且不物化agent_skill() {
    let cfg = AppConfig::from_file("src/shared/config/config.toml").expect("加载配置失败");
    let db = test_db().await;

    // LLM 夹具：未绑定 agent 时 resolver 回退到 conversation.model_id，该行必须真实存在
    let model_id = ensure_llm_fixture(&db, &cfg, "unbound").await;

    // 未绑定：conversation.agent_id = None
    let conv = operator::insert(
        &db,
        conversation::ActiveModel {
            tenant_id: Set(1),
            user_id: Set(1),
            title: Set("未绑定".into()),
            model_id: Set(Some(model_id)),
            system_prompt: Set(None),
            status: Set("idle".into()),
            max_turns: Set(0),
            max_cost_cny: Set(0.0),
            total_turns: Set(0),
            total_cost_cny: Set(0.0),
            artifacts: Set(serde_json::json!([])),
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
    cleanup_llm_fixtures(&db).await;
}
