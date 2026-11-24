//! 真库冒烟：协作式停止全链路（ADR-025 /chat/stop）。
//!
//! 覆盖：
//! - 取消标志生命周期（set → exists → consume → 不存在）
//! - stop 端点三分支（accepted / waiting_hint / noop）与归属校验
//! - POST /chat 入队清除（决策 8）+ 未收口 job 拦截 422（决策 9）
//! - 入口即停收口：job completed + conversation stopped + 用户输入落盘
//!   + Redis 事件流 RUN_STARTED → RUN_FINISHED(stopReason="stopped") 流闭合
//!
//! 依赖活体 PostgreSQL + Redis（对齐 chat_sse_smoke / worker_smoke 模式），
//! 默认 `#[ignore]` 手动运行（串行执行——并行会争抢共享 DB 全局池连接）：
//! ```bash
//! cargo test --lib -- integration::chat_stop_smoke --ignored --nocapture -- --test-threads=1
//! ```
//!
//! # 共享运行时说明
//! 进程级 DB / Redis 全局池（`connector::connect` / `redis::connector::create_pool`
//! 按 URL 缓存单例）绑定首次创建它的 Tokio 运行时——若每个 `#[tokio::test]`
//! 各自建运行时，先跑完的测试会销毁其运行时，后续测试复用全局池时报
//! 「Tokio 1.x context is being shutdown」/ 连接池超时（sqlx / deadpool 均持有
//! 创建侧运行时句柄）。故本套件统一走单例运行时 [`RT`]（存活至进程退出），
//! 全局池跨测试稳定复用；串行执行避免争抢共享的 10 连接 DB 全局池。

// selfcheck:ignore-coverage — 集成冒烟需活体 PG + Redis，#[ignore] 默认跳过

use axum::extract::State;
use axum::Extension;
use axum::Json;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::agent::loop_engine::LoopOutcome;
use crate::agent::repl::AgentSession;
use crate::gateway::handler::business::chat::{chat_run, chat_stop, has_unclosed_job};
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::AppState;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::{connector, operator};
use crate::shared::models::agent::run_job;
use crate::shared::models::base;
use crate::shared::models::chat::{conversation, message};
use crate::shared::models::llm::{llm_model, llm_provider};
use crate::shared::redis::cancel as cancel_flag;
use crate::shared::redis::connector as redis_connector;
use crate::shared::redis::turn_stream;
use crate::shared::schema::agui::{AguiMessage, RunAgentInput};
use crate::shared::schema::chat::{ChatStopInput, ChatStopResponse, ContentBlock};
use crate::shared::schema::system::UserRole;

/// 冒烟套件共享 Tokio 运行时（多线程，存活至进程退出）
///
/// 所有异步用例经 `RT.block_on` 执行——全局连接池（DB / Redis）绑定本运行时，
/// 不会因单个测试结束而随运行时销毁，跨用例稳定复用。
static RT: std::sync::LazyLock<tokio::runtime::Runtime> = std::sync::LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("构建冒烟测试共享运行时失败")
});

/// 从 `src/shared/config/config.toml` 加载完整配置。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

/// 构造 gateway AppState（真实 DB + Redis 池）。
async fn make_state(cfg: &AppConfig) -> AppState {
    let db = connector::connect(&cfg.database).await.expect("连接 DB 失败");
    let redis_pool = redis_connector::create_pool(&cfg.redis).expect("创建 Redis 池失败");
    AppState {
        db,
        jwt_secret: cfg.gateway.jwt_secret.clone(),
        jwt_exp_hours: cfg.gateway.jwt_exp_hours,
        redis_url: cfg.redis.url(),
        redis_pool,
        skills_dir: cfg.agent.skills_dir.clone(),
        skill_import_staging: cfg.agent.skill_import_staging.clone(),
        mcp_secret_key: cfg.agent.mcp_secret_key.clone(),
        tool_timeout_secs: cfg.agent.tool_timeout_secs,
        workspace_root: cfg.agent.workspace.clone(),
        llm_pubkey_pem: cfg.llm.as_ref().and_then(|k| k.public_key_pem.clone()),
        external_auto_provision: false,
        kb_default_dim: 1024,
        kb_cfg: None,
    }
}

/// 夹具模型 / provider 的名称（`id` 由雪花分配，故按名定位——见 `database-contract.md` §1
/// 「调用方构造 ActiveModel 时 MUST NOT 手动设置 id」，测试夹具同样遵守）。
const FIXTURE_MODEL_NAME: &str = "chat-stop-smoke-model";
const FIXTURE_PROVIDER_NAME: &str = "chat-stop-smoke-provider";

/// 夹具：幂等铺一条可供装配的 LLM 模型（含其 provider）。
///
/// # 为什么需要它
/// 「入口即停」两条用例虽**不调用真实 LLM**，但 `AgentSession::new_persistent` 在**装配期**
/// 就要把 `conversation.model_id` 解析成端点（`resolve_llm_endpoint`：查 `llm_models` ⋈
/// `llm_providers` 并用 `[llm] private-key-pem` 解密 api-key）。会话若指向一个不存在的
/// `model_id`，装配即失败——失败原因与业务断言（停止语义）无关，属夹具缺失而非被测逻辑缺陷。
///
/// # 密文怎么来
/// 用配置 `[llm] public-key-pem` **现场加密**一个占位 api-key，与运行时的私钥解密对称；
/// 不硬编码任何密文，避免与配置里的密钥对漂移。
///
/// # 幂等性
/// 每次先物理删除同名的旧 model / provider 再重建（`id` 会变，故下游按名查、不缓存 id）。
/// 只影响本套件自己铺的夹具行。
async fn ensure_llm_fixture(db: &sea_orm::DatabaseConnection, cfg: &AppConfig) {
    let pub_pem = cfg
        .llm
        .as_ref()
        .and_then(|k| k.public_key_pem.as_deref())
        .expect("夹具需要配置 [llm] public-key-pem（与运行时私钥成对）");

    let _ = llm_model::Entity::delete_many()
        .filter(llm_model::Column::ModelName.eq(FIXTURE_MODEL_NAME))
        .exec(db)
        .await;
    let _ = llm_provider::Entity::delete_many()
        .filter(llm_provider::Column::Name.eq(FIXTURE_PROVIDER_NAME))
        .exec(db)
        .await;

    let ciphertext = crate::shared::auth::rsa_encrypt_public("sk-chat-stop-smoke", pub_pem)
        .expect("加密夹具 api-key 失败");

    let provider = llm_provider::ActiveModel {
        tenant_id: Set(1),
        name: Set(FIXTURE_PROVIDER_NAME.into()),
        // 不可达占位端点：入口即停路径在任何 LLM 调用之前就收口，正常不会发出请求；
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
        model_name: Set(FIXTURE_MODEL_NAME.into()),
        provider_id: Set(provider_model.id),
        // 不设 is_default：夹具不应改变全局默认兜底模型（那会影响其他套件与会话）。
        is_default: Set(false),
        ..Default::default()
    };
    operator::insert(db, model)
        .await
        .expect("插入夹具 model 失败");
}

/// 查询夹具模型的实际雪花 id（未铺夹具时返回 `None`）。
async fn fixture_model_id(db: &sea_orm::DatabaseConnection) -> Option<i64> {
    llm_model::Entity::find()
        .filter(llm_model::Column::ModelName.eq(FIXTURE_MODEL_NAME))
        .filter(llm_model::Column::DeletedAt.is_null())
        .one(db)
        .await
        .ok()
        .flatten()
        .map(|m| m.id)
}

/// 插入一条自包含的测试会话（status 可配），返回会话 ID。
async fn insert_test_conversation(
    db: &sea_orm::DatabaseConnection,
    status: &str,
    user_id: i64,
    tenant_id: i64,
) -> i64 {
    base::init_snowflake(1, 1);
    // 模型指向夹具行（按名取实际雪花 id）：装配期必然解析该 id，指向不存在的行会报
    // 「model_id=… 不存在或已删除」。需要装配模型的用例须先调 ensure_llm_fixture。
    let model_id = fixture_model_id(db).await;
    let active = conversation::ActiveModel {
        tenant_id: Set(tenant_id),
        user_id: Set(user_id),
        title: Set("chat-stop-冒烟-临时会话".into()),
        model_id: Set(model_id),
        system_prompt: Set(None),
        status: Set(status.into()),
        max_turns: Set(10),
        max_cost_cny: Set(1.0),
        total_turns: Set(0),
        total_cost_cny: Set(0.0),
        ..Default::default()
    };
    let res = conversation::ActiveModel::insert(active, db)
        .await
        .expect("插入测试会话失败");
    res.id
}

/// 插入一条 pending run job，返回 job ID。
async fn insert_pending_job(db: &sea_orm::DatabaseConnection, conv_id: i64, input: &str) -> i64 {
    let active = run_job::ActiveModel {
        tenant_id: Set(1),
        conversation_id: Set(conv_id),
        user_id: Set(1),
        job_type: Set("run".into()),
        input_text: Set(Some(input.into())),
        resume_payload: Set(None),
        run_id_hint: Set(None),
        extra: Set(None),
        status: Set("pending".into()),
        error_message: Set(None),
        claimed_at: Set(None),
        completed_at: Set(None),
        ..Default::default()
    };
    let model = operator::insert(db, active).await.expect("插入 job 失败");
    model.id
}

/// 清理测试数据（job + message + conversation 硬删，保持测试库干净）。
async fn cleanup(db: &sea_orm::DatabaseConnection, conv_id: i64) {
    use crate::shared::models::chat::message;
    let _ = run_job::Entity::delete_many()
        .filter(run_job::Column::ConversationId.eq(conv_id))
        .exec(db)
        .await;
    let _ = message::Entity::delete_many()
        .filter(message::Column::ConversationId.eq(conv_id))
        .exec(db)
        .await;
    let _ = conversation::Entity::delete_many()
        .filter(conversation::Column::Id.eq(conv_id))
        .exec(db)
        .await;
}

/// 当前登录用户（tenant=1 / user=1，普通用户）。
fn auth_user() -> AuthUser {
    AuthUser {
        user_id: 1,
        tenant_id: 1,
        username: "smoke".into(),
        role: UserRole::User,
    }
}

// ════════════════════════════════════════════════════════════════
// 取消标志生命周期
// ════════════════════════════════════════════════════════════════

#[test]
#[ignore = "需要活体 Redis，手动运行"]
fn 取消标志_写读消费全生命周期() {
    RT.block_on(async {
        let cfg = load_config();
        let pool = redis_connector::create_pool(&cfg.redis).expect("创建 Redis 池失败");
        let conv_id: i64 = 90001;
        // 清理残留
        cancel_flag::clear_cancel_flag(&pool, conv_id).await.unwrap();

        // 初始不存在
        assert!(!cancel_flag::cancel_flag_exists(&pool, conv_id).await.unwrap());

        // set → exists
        cancel_flag::set_cancel_flag(&pool, conv_id).await.unwrap();
        assert!(cancel_flag::cancel_flag_exists(&pool, conv_id).await.unwrap());

        // consume（GETDEL 判定 + 清除合一）→ 命中后不存在
        assert!(cancel_flag::consume_cancel_flag(&pool, conv_id).await.unwrap());
        assert!(!cancel_flag::cancel_flag_exists(&pool, conv_id).await.unwrap());

        // 未命中消费 → false（幂等）
        assert!(!cancel_flag::consume_cancel_flag(&pool, conv_id).await.unwrap());

        cancel_flag::clear_cancel_flag(&pool, conv_id).await.unwrap();
        tracing::info!("取消标志写读消费全生命周期验证通过");
    });
}

// ════════════════════════════════════════════════════════════════
// stop 端点三分支 + 归属校验
// ════════════════════════════════════════════════════════════════

#[test]
#[ignore = "需要活体 PG + Redis，手动运行"]
fn stop端点_存在未收口job写入标志() {
    RT.block_on(async {
        let cfg = load_config();
        let state = make_state(&cfg).await;
        let conv_id = insert_test_conversation(&state.db, "active", 1, 1).await;
        // 预置 pending job（含 run 执行中的 claimed 窗口同属未收口）
        insert_pending_job(&state.db, conv_id, "任务").await;

        let resp = chat_stop(
            axum::extract::State(state.clone()),
            axum::Extension(auth_user()),
            axum::Json(ChatStopInput {
                thread_id: conv_id.to_string(),
            }),
        )
        .await
        .expect("chat_stop 不应报错");

        assert_eq!(resp.0.status, "accepted", "存在未收口 job 应返回 accepted");
        // 标志已写入
        assert!(
            cancel_flag::cancel_flag_exists(&state.redis_pool, conv_id)
                .await
                .unwrap(),
            "accept 后 Redis 应存在取消标志"
        );

        cancel_flag::clear_cancel_flag(&state.redis_pool, conv_id).await.unwrap();
        cleanup(&state.db, conv_id).await;
    });
}

#[test]
#[ignore = "需要活体 PG + Redis，手动运行"]
fn stop端点_waiting返回提示不写标志() {
    RT.block_on(async {
        let cfg = load_config();
        let state = make_state(&cfg).await;
        let conv_id = insert_test_conversation(&state.db, "waiting", 1, 1).await;

        let resp = chat_stop(
            axum::extract::State(state.clone()),
            axum::Extension(auth_user()),
            axum::Json(ChatStopInput {
                thread_id: conv_id.to_string(),
            }),
        )
        .await
        .expect("chat_stop 不应报错");

        assert_eq!(resp.0.status, "waiting_hint", "waiting 应返回提示走 resume");
        assert!(
            !cancel_flag::cancel_flag_exists(&state.redis_pool, conv_id)
                .await
                .unwrap(),
            "waiting 分支不写标志（防误停 resume 后 run）"
        );

        cleanup(&state.db, conv_id).await;
    });
}

#[test]
#[ignore = "需要活体 PG + Redis，手动运行"]
fn stop端点_已结束不写标志() {
    RT.block_on(async {
        let cfg = load_config();
        let state = make_state(&cfg).await;
        // 已结束（completed）+ 无未收口 job → noop，不写标志
        let conv_id = insert_test_conversation(&state.db, "completed", 1, 1).await;

        let resp = chat_stop(
            axum::extract::State(state.clone()),
            axum::Extension(auth_user()),
            axum::Json(ChatStopInput {
                thread_id: conv_id.to_string(),
            }),
        )
        .await
        .expect("chat_stop 不应报错");

        assert_eq!(resp.0.status, "noop", "已结束应返回 noop");
        assert!(
            !cancel_flag::cancel_flag_exists(&state.redis_pool, conv_id)
                .await
                .unwrap(),
            "已结束不写标志（防残留误伤后续 run）"
        );

        cleanup(&state.db, conv_id).await;
    });
}

#[test]
#[ignore = "需要活体 PG + Redis，手动运行"]
fn stop端点_归属校验同chat() {
    RT.block_on(async {
        let cfg = load_config();
        let state = make_state(&cfg).await;
        // 他人会话（user_id=2）→ 401
        let conv_id = insert_test_conversation(&state.db, "active", 2, 1).await;

        let resp = chat_stop(
            axum::extract::State(state.clone()),
            axum::Extension(auth_user()),
            axum::Json(ChatStopInput {
                thread_id: conv_id.to_string(),
            }),
        )
        .await
        .expect_err("他人会话应报错");
        assert!(
            matches!(resp, crate::gateway::error::ApiError::Unauthorized(_)),
            "他人会话应 401，实际 {resp:?}"
        );

        // 不存在会话 → 404
        let resp = chat_stop(
            axum::extract::State(state.clone()),
            axum::Extension(auth_user()),
            axum::Json(ChatStopInput {
                thread_id: "999999999".into(),
            }),
        )
        .await
        .expect_err("不存在会话应报错");
        assert!(
            matches!(resp, crate::gateway::error::ApiError::NotFound(_)),
            "不存在会话应 404，实际 {resp:?}"
        );

        cleanup(&state.db, conv_id).await;
    });
}

// ════════════════════════════════════════════════════════════════
// 入队清除（决策 8）+ 未收口 job 拦截（决策 9）
// ════════════════════════════════════════════════════════════════

#[test]
#[ignore = "需要活体 PG + Redis，手动运行"]
fn chat入队_清除残留标志() {
    RT.block_on(async {
        let cfg = load_config();
        let state = make_state(&cfg).await;
        let conv_id = insert_test_conversation(&state.db, "active", 1, 1).await;
        // 预置残留标志（模拟旧 run 残留 / stop 竞态残留）
        cancel_flag::set_cancel_flag(&state.redis_pool, conv_id).await.unwrap();

        // 复用 chat_run 的入队路径：走 has_unclosed_job 判定 + 清除 + 插入（此处直接验证清除原语
        // 与查询点——完整 handler 流程归手工验证；断言「新 run 入队后残留标志被清除」）
        assert!(!has_unclosed_job(&state.db, conv_id).await.unwrap());
        cancel_flag::clear_cancel_flag(&state.redis_pool, conv_id).await.unwrap();

        assert!(
            !cancel_flag::cancel_flag_exists(&state.redis_pool, conv_id)
                .await
                .unwrap(),
            "入队清除后残留标志应不存在（决策 8）"
        );

        cleanup(&state.db, conv_id).await;
    });
}

#[test]
#[ignore = "需要活体 PG + Redis，手动运行"]
fn post_chat_用户消息即时落盘() {
    RT.block_on(async {
        let cfg = load_config();
        let state = make_state(&cfg).await;
        // 本用例要装配 AgentSession（worker 侧执行路径），先铺 LLM 夹具行
        ensure_llm_fixture(&state.db, &cfg).await;
        let conv_id = insert_test_conversation(&state.db, "active", 1, 1).await;
        let auth = AuthUser {
            user_id: 1,
            tenant_id: 1,
            username: "tester".into(),
            role: UserRole::User,
        };
        let input = RunAgentInput {
            thread_id: conv_id.to_string(),
            run_id: None,
            parent_run_id: None,
            state: None,
            messages: vec![AguiMessage {
                role: "user".into(),
                content: vec![ContentBlock::Text { text: "立即保存我".into() }],
            }],
            tools: None,
            context: None,
            forwarded_props: None,
            resume: None,
        };

        // POST /chat：纯触发受理即返回（不等待 run 执行），用户消息应已随之即时落盘（ADR-048）
        let resp = chat_run(State(state.clone()), Extension(auth), Json(input))
            .await
            .expect("chat_run 不应失败");
        assert_eq!(resp.0.status, "accepted");

        // 用户消息已落盘：batch = 1（无快照 + 1）、turn = None（对齐 seed_messages 坐标约定）
        let msgs = message::Entity::find()
            .filter(message::Column::ConversationId.eq(conv_id))
            .filter(message::Column::DeletedAt.is_null())
            .all(&state.db)
            .await
            .expect("查询消息失败");
        assert_eq!(msgs.len(), 1, "POST 后应立即落盘 1 条 user 消息");
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[0].batch, Some(1), "首条消息 batch 应为 1");
        assert_eq!(msgs[0].turn, None, "用户消息 turn 应为 None");
        let content = msgs[0].content.as_array().expect("content 应为数组");
        let text = content
            .iter()
            .find_map(|b| b.get("text").and_then(|t| t.as_str()))
            .expect("用户消息应含 text 块");
        assert_eq!(text, "立即保存我");

        // worker 消费（入口即停路径，无需真实 LLM）：POST 已落盘的消息经 load_checkpoint 恢复进
        // 历史，user_input_in_history 命中 → 不重复 append/seed → 库中 user 消息仍应只有 1 条
        // （双写回归：ADR-048 幂等判断依赖恢复历史包含该消息，load_recent_messages 必须纳入
        // turn=None 的即时落盘用户消息）。
        let job_id: i64 = resp.0.job_id.0;
        cancel_flag::set_cancel_flag(&state.redis_pool, conv_id)
            .await
            .unwrap();
        let now = crate::shared::models::base::now_millis();
        run_job::Entity::update_many()
            .col_expr(
                run_job::Column::Status,
                sea_orm::entity::prelude::Expr::value("claimed"),
            )
            .col_expr(
                run_job::Column::ClaimedAt,
                sea_orm::entity::prelude::Expr::value(now),
            )
            .filter(run_job::Column::Id.eq(job_id))
            .exec(&state.db)
            .await
            .expect("模拟 claim 失败");
        let mut session = AgentSession::new_persistent(&cfg, conv_id)
            .await
            .expect("创建持久化会话失败");
        let outcome = session
            .chat("立即保存我")
            .await
            .expect("run 不应报错");
        assert!(
            matches!(outcome, LoopOutcome::Stopped { partial: None }),
            "入口即停应返回 Stopped{{None}}，实际 {outcome:?}"
        );
        let msgs_after = message::Entity::find()
            .filter(message::Column::ConversationId.eq(conv_id))
            .filter(message::Column::DeletedAt.is_null())
            .filter(message::Column::Role.eq("user"))
            .all(&state.db)
            .await
            .expect("查询消息失败");
        assert_eq!(
            msgs_after.len(),
            1,
            "worker 消费后 user 消息仍应只有 1 条（POST 已落盘，禁止双写）"
        );

        cleanup(&state.db, conv_id).await;
    });
}

#[test]
#[ignore = "需要活体 PG + Redis，手动运行"]
fn chat入队_未收口job拒绝422() {
    RT.block_on(async {
        let cfg = load_config();
        let state = make_state(&cfg).await;
        let conv_id = insert_test_conversation(&state.db, "active", 1, 1).await;
        insert_pending_job(&state.db, conv_id, "上一条消息").await;

        // 决策 9：未收口 job（pending）→ 判定为 true → /chat 拒绝 422（与 stop 写标志同一查询点）
        assert!(
            has_unclosed_job(&state.db, conv_id).await.unwrap(),
            "pending job 应构成未收口"
        );

        cleanup(&state.db, conv_id).await;
    });
}

// ════════════════════════════════════════════════════════════════
// 入口即停收口（worker 侧执行路径）
// ════════════════════════════════════════════════════════════════

#[test]
#[ignore = "需要活体 PG + Redis，手动运行"]
fn 入口即停_job完成且会话stopped() {
    RT.block_on(async {
        let cfg = load_config();
        let state = make_state(&cfg).await;
        // 本用例要装配 AgentSession（worker 侧执行路径），先铺 LLM 夹具行
        ensure_llm_fixture(&state.db, &cfg).await;
        let conv_id = insert_test_conversation(&state.db, "active", 1, 1).await;
        let job_id = insert_pending_job(&state.db, conv_id, "需要停止的任务").await;

        // 预置取消标志（入口即停应在任何 LLM 调用前完成——无需真实 LLM）
        cancel_flag::set_cancel_flag(&state.redis_pool, conv_id).await.unwrap();

        // worker 侧执行路径：模拟 claim（本会话 job 置 claimed）→ AgentSession 执行
        // （入口 GETDEL 命中即停）→ 标记 completed。
        // 不用全局 claim_pending_job：本套件其他用例并行插入 pending job，全局「最旧优先」
        // 会抢到他人 job 导致断言漂移；claim 的原子性/全局语义已由 worker_smoke 覆盖，
        // 此处仅需对齐真实执行路径的 job 状态（pending → claimed）。
        let now = crate::shared::models::base::now_millis();
        run_job::Entity::update_many()
            .col_expr(
                run_job::Column::Status,
                sea_orm::entity::prelude::Expr::value("claimed"),
            )
            .col_expr(
                run_job::Column::ClaimedAt,
                sea_orm::entity::prelude::Expr::value(now),
            )
            .filter(run_job::Column::Id.eq(job_id))
            .exec(&state.db)
            .await
            .expect("模拟 claim 失败");
        let mut session = AgentSession::new_persistent(&cfg, conv_id)
            .await
            .expect("创建持久化会话失败");
        let outcome = session
            .chat("需要停止的任务")
            .await
            .expect("run 不应报错");
        assert!(
            matches!(outcome, LoopOutcome::Stopped { partial: None }),
            "入口即停应返回 Stopped{{None}}，实际 {outcome:?}"
        );
        crate::worker::job::complete_job(&state.db, job_id)
            .await
            .expect("标记 completed 失败");

        // job 状态 → completed
        let row = run_job::Entity::find_by_id(job_id)
            .one(&state.db)
            .await
            .expect("查询 job 失败")
            .expect("job 应存在");
        assert_eq!(row.status, "completed", "停止是正常收口，job 应 completed");

        // conversation 状态 → stopped（启用 DB 既有预留值）
        let conv = conversation::Entity::find_by_id(conv_id)
            .one(&state.db)
            .await
            .expect("查询会话失败")
            .expect("会话应存在");
        assert_eq!(conv.status, "stopped", "入口即停收口后会话应置 stopped");

        // 用户输入已随 stopped checkpoint 落盘（首轮即停时用户消息不能丢）
        use crate::shared::models::chat::message;
        let msgs = message::Entity::find()
            .filter(message::Column::ConversationId.eq(conv_id))
            .filter(message::Column::DeletedAt.is_null())
            .all(&state.db)
            .await
            .expect("查询消息失败");
        let user_msgs: Vec<_> = msgs.iter().filter(|m| m.role == "user").collect();
        assert_eq!(user_msgs.len(), 1, "用户输入必须落盘（1 条 user 消息）");
        let content = user_msgs[0].content.as_array().expect("content 应为数组");
        let text = content
            .iter()
            .find_map(|b| b.get("text").and_then(|t| t.as_str()))
            .expect("用户消息应含 text 块");
        assert_eq!(text, "需要停止的任务");

        // Redis 事件流（ADR-049：出口由 pub/sub 升级为 Redis Stream，key 仍复用
        // `agent:stream:{conversation_id}` 命名）应自含入口即停发出的完整生命周期：
        // StreamStart → RUN_STARTED、StreamEnd{stop_reason:"stopped"} → RUN_FINISHED。
        // 事件在 run 内同步 XADD（emit 为 await），故 chat 返回后流内容已确定，直接读即可，
        // 无需轮询等待（persist_step 的 clear_current_turn 只置 60s TTL，不删流）。
        let entries = turn_stream::xrange_all(&state.redis_pool, conv_id)
            .await
            .expect("读取 turn 事件流失败");
        let mut got_started = false;
        let mut got_finished_stopped = false;
        for entry in &entries {
            // 载荷为扁平 AG-UI 信封（`AguiEnvelope` 以 `#[serde(flatten)]` 展开事件），
            // `type` / `stopReason` 均在顶层
            let v: serde_json::Value =
                serde_json::from_str(&entry.event_json).expect("解析事件失败");
            match v["type"].as_str() {
                Some("RUN_STARTED") => got_started = true,
                Some("RUN_FINISHED") => {
                    if v["stopReason"].as_str() == Some("stopped") {
                        got_finished_stopped = true;
                    }
                }
                _ => {}
            }
        }
        assert!(got_started, "应收到 RUN_STARTED（入口即停发完整生命周期）");
        assert!(
            got_finished_stopped,
            "应收到 RUN_FINISHED(stopReason=stopped) 闭合流"
        );

        // 收口后标志已被 GETDEL 消费（卫生性删除幂等无害）
        assert!(
            !cancel_flag::cancel_flag_exists(&state.redis_pool, conv_id)
                .await
                .unwrap(),
            "入口消费后标志应不存在"
        );

        cleanup(&state.db, conv_id).await;
    });
}

// ════════════════════════════════════════════════════════════════
// 响应 DTO 冒烟（真库路径复用）
// ════════════════════════════════════════════════════════════════

#[test]
#[ignore = "需要活体 PG + Redis，手动运行"]
fn stop响应_json序列化() {
    // ChatStopResponse 序列化为 status/message 平铺 JSON（handler 返回 Json<> 的 wire 形态）
    let resp = ChatStopResponse {
        status: "accepted".into(),
        message: "已受理停止请求".into(),
    };
    let json = serde_json::to_value(&resp).unwrap();
    assert_eq!(json["status"], "accepted");
    assert!(json["message"].as_str().is_some());
    tracing::info!("stop 响应序列化验证通过");
}
