//! Agent 可复用会话——交互式验证 / 多轮对话的运行时封装
//!
//! [`AgentSession`] 将 LoopEngine + Session 的装配与多轮对话语义封装为
//! 一个可复用的会话对象，供 CLI REPL（`mas agent repl`）与未来
//! gateway 多轮对话场景调用。
//!
//! 设计要点：
//! - 会话常驻：engine / session 在会话生命周期内只构造一次，`chat` 多次调用
//! - 双模式：纯内存（不连 DB，快速验证）与持久化（关联 conversation，支持挂起恢复）
//! - 挂起/恢复：持久化模式挂起后必须先 `resume` 提交决策（HITL 语义由
//!   LoopEngine 保证）；纯内存模式挂起后可继续 `chat` 直接追加输入

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sea_orm::DatabaseConnection;

use crate::agent::context::ContextConfig;
use crate::agent::loop_engine::{LoopEngine, LoopOutcome};
use crate::agent::provider::{LlmProvider, NoopSink, RedisStreamSink};
use crate::agent::session::{Budget, RunStatus, Session, SessionConfig, SuspendedCall};
use crate::agent::{
    assemble_kb_search, build_hooks, build_registry, ResumeDecision, MASTER_SYSTEM_PROMPT,
};
use crate::shared::config::loader::AppConfig;
use crate::shared::schema::chat::ConversationHistory;

/// 会话运行模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentMode {
    /// 纯内存模式——不连 DB，不持久化，适合快速验证 loop 行为
    InMemory,
    /// 持久化模式——关联 DB conversation，消息/审计/快照落盘，支持挂起恢复
    Persistent { conversation_id: i64 },
}

/// 可复用 Agent 会话
///
/// 持有 LoopEngine（推理/工具/Hook）与 Session（历史/预算/挂起状态）一次装配、
/// 多次调用。`chat` 返回 [`LoopOutcome`]，调用方按结果展示或触发恢复流程。
pub struct AgentSession {
    /// Master loop 引擎（provider / registry / hooks / store / sink 全封装）
    engine: LoopEngine,
    /// 会话运行时状态（历史 / 预算 / 挂起清单）
    session: Session,
    /// 运行模式
    mode: AgentMode,
    /// 持久化模式的 DB 连接（`chat` 前标记 running 用；InMemory 为 None）
    db: Option<DatabaseConnection>,
    /// 取消协调器（ADR-025；持久化模式装配，纯内存为 None——安全点短路为 false）
    cancel: Option<Arc<crate::agent::cancel::RunCancel>>,
}

impl AgentSession {
    /// 创建纯内存会话（不连 DB，不持久化）
    ///
    /// 从 `cfg.agent` 装配 provider / 内置工具 / hook 引擎，workspace 按
    /// `tmp-{session_id}` 隔离。适合快速验证与单元测试（测试可注入 mock provider）。
    pub async fn new_in_memory(cfg: &AppConfig) -> anyhow::Result<Self> {
        // CLI/demo/内存模式：从环境变量装配端点（读不到直接 panic，plan 24 步骤 2/6）
        let ep = crate::agent::provider::endpoint_from_env();
        let provider = crate::agent::provider::build_provider_from_endpoint(&ep)?;
        Self::new_in_memory_with_provider(cfg, provider).await
    }

    /// 创建纯内存会话（可注入自定义 provider，测试用）
    ///
    /// 单元测试通过 mock provider 验证会话语义，无需真实 LLM 连通。
    pub async fn new_in_memory_with_provider(
        cfg: &AppConfig,
        provider: Box<dyn LlmProvider>,
    ) -> anyhow::Result<Self> {
        // 纯内存模式：不注入 DB（记忆工具降级为空读/跳过）
        let mut registry = build_registry(cfg, None);
        // 技能装配（启用时注册 activate_skill；失败不阻断）
        let skills = crate::agent::build_skills(cfg, &mut registry, None, 1).await?;
        let hooks = build_hooks();

        let session_config = session_config(cfg);
        let mut session = Session::new_in_memory(session_config, 1, 1);
        session.ensure_workspace().await?;

        // 纯内存模式用 NoopSink——丢弃所有流式事件
        let sink = Arc::new(NoopSink);

        let mut ctx_cfg = ctx_config(cfg);
        ctx_cfg.skills = skills;
        let engine = LoopEngine::new(provider, registry, hooks, None, sink, ctx_cfg);
        Ok(Self {
            engine,
            session,
            mode: AgentMode::InMemory,
            db: None,
            cancel: None,
        })
    }

    /// 创建持久化会话（关联 DB conversation，演进重构步骤 5 挂起恢复前提）
    ///
    /// 连接 DB 解析 conversation 身份与绑定 agent（ADR-032），装配按会话绑定的
    /// ability 面：provider 的 model（agent/conversation 覆盖）、技能、MCP 绑定集、
    /// base_prompt 与预算；未绑定则维持现状装配。消息/审计/快照经 checkpoint 落盘，
    /// 流式事件发布到 Redis。conversation 需已存在（由调用方创建）。
    pub async fn new_persistent(cfg: &AppConfig, conversation_id: i64) -> anyhow::Result<Self> {
        let hooks = build_hooks();

        let db = crate::shared::db::connector::connect(&cfg.database).await?;
        // ① 会话上下文：解析 tenant/user/agent_id/model（含绑定 agent，ADR-032）
        let ctx = crate::agent::store::ConversationContext::new(db.clone(), conversation_id).await?;
        // ② 装配决策：绑定 agent / 模型覆盖 / base_prompt / 预算
        let rt = crate::agent::resolve_runtime_cfg(
            &ctx,
            cfg.agent.max_turns,
            cfg.agent.max_cost_cny,
        )
        .await?;
        // ③ provider 按 model_id 解析端点（conversation.model_id 优先 → agent.model_id → is_default 兜底）
        //    DB 读侧用 [llm] 私钥解密 api-key（plan 24 步骤 5/9）
        let private_pem = cfg
            .llm
            .as_ref()
            .and_then(|k| k.private_key_pem.as_deref())
            .ok_or_else(|| {
                anyhow::anyhow!("缺少 [llm] private-key-pem，无法解析模型端点（DB LLM 资源需私钥解密）")
            })?;
        let endpoint = crate::agent::llm::resolve_llm_endpoint(
            ctx.db(),
            rt.model_id,
            private_pem,
            cfg.llm.as_ref().map(|k| k.tls_insecure).unwrap_or(false),
        )
        .await?;
        let provider = crate::agent::provider::build_provider_from_endpoint(&endpoint)?;
        // ④ 持久化模式：记忆工具注入 DB 连接（读写 mem_hot 表）
        let mut registry = build_registry(cfg, Some(db.clone()));

        // 知识库 kb_search 装配（ADR-064 决策 6，门禁第 1 层）：
        // 仅当 [kb] 启用且该 agent 存在已关联并启用的知识库时注册工具；
        // 未关联 → 工具根本不存在于本会话工具列表。装配失败不阻断会话启动。
        if cfg.kb.as_ref().is_some_and(|k| k.enable) {
            if let Some(agent_id) = ctx.agent_id() {
                match assemble_kb_search(cfg, &db, ctx.tenant_id(), agent_id, &mut registry).await {
                    Ok(true) => {}
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(agent_id, error = %e, "kb_search 装配失败（不阻断会话启动）")
                    }
                }
            }
        }

        // ⑥ session 用 rt.base_prompt / rt 预算（而非固定 MASTER + cfg 默认）
        let mut session = Session::new(
            SessionConfig {
                system_prompt: rt.base_prompt.clone(),
                workspace_root: PathBuf::from(&cfg.agent.workspace),
                max_turns: rt.max_turns,
                max_cost_cny: rt.max_cost_cny,
                tool_timeout_secs: cfg.agent.tool_timeout_secs,
                compaction_threshold: cfg.agent.compaction_threshold,
            },
            conversation_id,
            ctx.tenant_id(),
            ctx.user_id(),
        );
        session.ensure_workspace().await?;

        // ⑤ 技能装配：绑定 → materialize_skills + build_skills_for_bound；未绑定 → 租户全量现状
        let skills = match &rt.agent_def {
            Some(def) => {
                let materialized = crate::agent::external::agentdef::materialize_skills(
                    &session.workspace,
                    &def.skills,
                )
                .await?;
                crate::agent::build_skills_for_bound(cfg, &mut registry, materialized).await?
            }
            None => {
                crate::agent::build_skills(cfg, &mut registry, Some(&db), ctx.tenant_id()).await?
            }
        };

        // 持久化模式用 RedisStreamSink——流式事件发布到 redis pub/sub
        // 旧 ArtifactSink 三段式产物事件机制已废弃（ADR-028 取代 ADR-013，决策 4）：
        // 不再按 tenant 规则装配旁路装饰器，直接使用 RedisStreamSink（worker 经
        // new_persistent 复用此路径，一并生效）；旧代码与 agent_artifact_rules 数据保留。
        let redis_pool = crate::shared::redis::connector::create_pool(&cfg.redis)?;
        let sink: Arc<dyn crate::agent::provider::StreamEventSink> = Arc::new(
            RedisStreamSink::new(redis_pool.clone(), conversation_id, session.id.clone()),
        );

        let mut ctx_cfg = ctx_config(cfg);
        ctx_cfg.base_prompt = rt.base_prompt;
        ctx_cfg.skills = skills;
        let mut engine = LoopEngine::new(
            provider,
            registry,
            hooks,
            Some(ctx),
            sink,
            ctx_cfg,
        );
        // MCP 装配（ADR-032）：绑定 → 仅 agent 绑定集；未绑定 → tenant 全量（现状）
        if cfg.agent.mcp_enable {
            let bound = rt.agent_def.as_ref().map(|def| def.mcps.clone());
            engine.enable_mcp(cfg, bound);
        }
        // 协作式停止装配（ADR-025）：RunCancel 复用 RedisStreamSink 同池；
        // engine 与 AgentSession 共享同一 Arc（engine 安全点检查 / chat 挂 watcher）
        let cancel = Arc::new(crate::agent::cancel::RunCancel::new(
            redis_pool.clone(),
            conversation_id,
        ));
        engine.enable_cancel(cancel.clone());
        Ok(Self {
            engine,
            session,
            mode: AgentMode::Persistent { conversation_id },
            db: Some(db),
            cancel: Some(cancel),
        })
    }

    /// 发起一轮对话（多轮对话语义）
    ///
    /// - 纯内存模式：直接基于会话历史追加输入并运行 loop
    /// - 持久化模式：先标记 `running`（对齐 `agent::run_loop` 入口语义），
    ///   再运行 loop；每次运行内部从 checkpoint 恢复执行现场
    ///
    /// 返回 `Suspended` 时，持久化模式必须经 [`resume`](Self::resume)
    /// 提交决策后才能继续；纯内存模式可直接再次 `chat`。
    pub async fn chat(&mut self, input: &str) -> anyhow::Result<LoopOutcome> {
        // 持久化模式：入口标记 running（对齐 run_loop 语义）
        if let (Some(db), AgentMode::Persistent { conversation_id }) = (&self.db, self.mode) {
            let ctx = crate::agent::store::ConversationContext::new(db.clone(), conversation_id)
                .await?;
            ctx.update_status("running", 0, 0.0).await?;
        }
        // 挂 watcher（ADR-025）：run 全周期观察 Redis 取消标志；RAII 随 run 结束中止
        let _watch = self.cancel.as_ref().map(|c| c.spawn_watcher());
        self.engine.run(&mut self.session, input).await
    }

    /// 提交决策恢复挂起的 run（仅持久化模式可用）
    ///
    /// 决策经 `agent_resume_decisions` 表落盘后重跑 run 主流程
    /// （checkpoint 恢复 → 消费决策 → replay 挂起调用 → 继续 step loop）。
    /// 纯内存模式调用会返回错误（LoopEngine 强制要求 store）。
    pub async fn resume(&mut self, decisions: &[ResumeDecision]) -> anyhow::Result<LoopOutcome> {
        // 同样挂 watcher（ADR-025 决策 8：resume 与 run 统一处理——resume 入口即停亦生效）
        let _watch = self.cancel.as_ref().map(|c| c.spawn_watcher());
        self.engine.resume(&mut self.session, decisions).await
    }

    /// 当前运行模式
    pub fn mode(&self) -> AgentMode {
        self.mode
    }

    /// 关联的 conversation ID（纯内存模式为 None）
    pub fn conversation_id(&self) -> Option<i64> {
        match self.mode {
            AgentMode::InMemory => None,
            AgentMode::Persistent { conversation_id } => Some(conversation_id),
        }
    }

    /// 运行时 session ID（UUID，日志追踪用）
    pub fn session_id(&self) -> &str {
        &self.session.id
    }

    /// 对话历史（只读）
    pub fn history(&self) -> &ConversationHistory {
        &self.session.history
    }

    /// 预算追踪（只读）
    pub fn budget(&self) -> &Budget {
        &self.session.budget
    }

    /// run 生命周期状态（Running / Waiting / Done）
    pub fn run_status(&self) -> RunStatus {
        self.session.run_status
    }

    /// 挂起中的工具调用清单（run_status == Waiting 时有值）
    pub fn suspended_calls(&self) -> &[SuspendedCall] {
        &self.session.suspended_calls
    }

    /// 隔离 workspace 路径
    pub fn workspace(&self) -> &Path {
        &self.session.workspace
    }

    /// 工具注册表清单：(名称, 只读, 终止) 按名称排序（诊断展示用）
    pub fn tool_entries(&self) -> Vec<(String, bool, bool)> {
        self.engine.tool_entries()
    }
}

// ── 装配辅助（与 agent::mod 的 run_loop 装配保持一致） ──

/// AgentConfig → SessionConfig 映射（plan 03 步骤 5 映射约定）
fn session_config(cfg: &AppConfig) -> SessionConfig {
    SessionConfig {
        system_prompt: MASTER_SYSTEM_PROMPT.to_string(),
        workspace_root: PathBuf::from(&cfg.agent.workspace),
        max_turns: cfg.agent.max_turns,
        max_cost_cny: cfg.agent.max_cost_cny,
        tool_timeout_secs: cfg.agent.tool_timeout_secs,
        compaction_threshold: cfg.agent.compaction_threshold,
    }
}

/// AgentConfig → ContextConfig 映射
fn ctx_config(cfg: &AppConfig) -> ContextConfig {
    ContextConfig {
        base_prompt: MASTER_SYSTEM_PROMPT.to_string(),
        compaction_threshold: cfg.agent.compaction_threshold,
        max_warm_records: cfg.agent.max_warm_records,
        tool_output_max_bytes: cfg.agent.tool_output_max_bytes,
        skills: None, // 调用处经 build_skills 覆盖（plan 08）
    }
}
