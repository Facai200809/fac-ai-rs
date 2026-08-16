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
use crate::agent::{build_hooks, build_registry, ResumeDecision, MASTER_SYSTEM_PROMPT};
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
        let provider = crate::agent::provider::build_provider(&cfg.agent.llm)?;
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
    /// 连接 DB 解析 conversation 身份，消息/审计/快照经 checkpoint 落盘，
    /// 流式事件发布到 Redis。conversation 需已存在（由调用方创建）。
    pub async fn new_persistent(cfg: &AppConfig, conversation_id: i64) -> anyhow::Result<Self> {
        let provider = crate::agent::provider::build_provider(&cfg.agent.llm)?;
        let hooks = build_hooks();

        let db = crate::shared::db::connector::connect(&cfg.database).await?;
        let ctx = crate::agent::store::ConversationContext::new(db.clone(), conversation_id).await?;
        // 持久化模式：记忆工具注入 DB 连接（读写 mem_hot 表）
        let mut registry = build_registry(cfg, Some(db.clone()));
        // 技能装配（持久化模式合并租户技能；失败不阻断）
        let skills = crate::agent::build_skills(cfg, &mut registry, Some(&db), ctx.tenant_id()).await?;

        let mut session = Session::new(
            session_config(cfg),
            conversation_id,
            ctx.tenant_id(),
            ctx.user_id(),
        );
        session.ensure_workspace().await?;

        // 持久化模式用 RedisStreamSink——流式事件发布到 redis pub/sub
        let redis_pool = crate::shared::redis::connector::create_pool(&cfg.redis)?;
        let redis_sink = Arc::new(RedisStreamSink::new(
            redis_pool.clone(),
            conversation_id,
            session.id.clone(),
        ));

        // 查询 artifact 规则，有规则则包装 ArtifactSink
        let sink: Arc<dyn crate::agent::provider::StreamEventSink> = {
            let rules = crate::agent::provider::artifact_rule::list_enabled_by_tenant(
                &db,
                ctx.tenant_id(),
            )
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "artifact 规则加载失败，跳过产物拦截");
                vec![]
            });
            if rules.is_empty() {
                redis_sink // 无规则——直接用 RedisStreamSink（零开销）
            } else {
                tracing::info!(rule_count = rules.len(), "装配 ArtifactSink 产物拦截器");
                Arc::new(crate::agent::provider::artifact_sink::ArtifactSink::new(
                    redis_sink,
                    rules,
                ))
            }
        };

        let mut ctx_cfg = ctx_config(cfg);
        ctx_cfg.skills = skills;
        let mut engine = LoopEngine::new(
            provider,
            registry,
            hooks,
            Some(ctx),
            sink,
            ctx_cfg,
        );
        // MCP 装配（对齐 build_persistent_engine；纯内存模式不装配——无 DB 连接）
        if cfg.agent.mcp_enable {
            engine.enable_mcp(cfg);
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
        max_cost_usd: cfg.agent.max_cost_usd,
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
