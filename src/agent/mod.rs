//! Agent 核心运行时——Master Loop
//!
//! 架构：
//! - LoopEngine：tool-use 状态机核心循环
//! - Provider：LLM 推理抽象层
//! - ToolRegistry：工具注册与查找
//! - HookEngine：工具调用拦截/审计
//! - Session：会话状态与预算

// selfcheck:ignore-println
// 本文件 print_outcome 中的 println! 为 CLI 占位输出（coding-rule.md §3 豁免），
// 非日志用途；其余日志一律使用 tracing。标记豁免避免每次变更误报 WARN。

/// 工具子系统（步骤 1+2+7+8）：Tool trait + ToolRegistry + 内置工具
pub mod tool;
/// Hook 引擎（步骤 3）：PreToolUse / PostToolUse 拦截点
pub mod hook;
/// Session 管理（步骤 4）：会话状态 + 预算追踪 + 上下文管理
pub mod session;
/// Agent 持久化入口（步骤 4）：ConversationContext
pub mod store;
/// LLM Provider 适配层（步骤 5）：LlmProvider trait + genai 封装
pub mod provider;
/// LLM 运行时模型解析器（plan 24 步骤 5）：model_id → ResolvedLlmEndpoint
pub mod llm;
/// Master Loop 引擎（步骤 6）：reason → tool → feedback 状态机核心循环
pub mod loop_engine;
/// 上下文管理（plan 03，依据 ADR-002 重构）：ContextBuilder / MemoryInjector / OutputTruncator
pub mod context;
/// 外部扩展（plan 08）：Skill 扩展层（MCP / A2A 后续计划接入）
pub mod external;
/// 可复用会话（交互式验证 REPL / 多轮对话）：AgentSession
pub mod repl;
/// 对话标题自动生成（ADR-023）：首轮 batch 时根据用户输入生成标题
pub mod title;
/// 协作式停止协调器（ADR-025）：取消令牌 + Redis 观察 watcher
pub mod cancel;

use std::path::PathBuf;
use std::sync::Arc;

use sea_orm::DatabaseConnection;

use crate::shared::config::loader::AppConfig;
use crate::shared::redis::connector as redis_connector;

/// Master loop 的 system prompt（base_prompt，不含工具清单——
/// 工具能力描述由 ContextBuilder 从注册表动态生成，注册表即真相源）
const MASTER_SYSTEM_PROMPT: &str = "\
你是一个通用任务智能体。你可以使用工具完成用户的任务。\n\
\n\
原则：\n\
1. 大数据处理先把脚本写入 workspace（.ts/.tsx/.js，用 write_file），再用 run_script_by_deno 传 file_path 执行，失败用 edit_file 修补，不要试图全量读入\n\
2. 任务完成后必须调用 finish\n\
3. 缺少必要信息时调用 ask_user 而非猜测\n\
4. 思考过程不超过 200 字——200 字内没有结论的事直接调工具验证，而非反复猜测对错\n\
";

/// Agent 命令入口
///
/// `agent run "问题"`  → 启动 master loop
/// `agent demo chat`   → 原有 provider demo（保留）
pub async fn run(cfg: &AppConfig, cmd: AgentCommand) -> anyhow::Result<()> {
    match cmd {
        AgentCommand::Run {
            conversation_id,
            input,
            max_turns,
        } => run_loop(cfg, conversation_id, &input, max_turns).await,
        AgentCommand::Resume {
            conversation_id,
            decisions,
        } => resume_loop(cfg, conversation_id, decisions).await,
        AgentCommand::Demo { kind } => {
            let ep = provider::endpoint_from_env();
            provider::run_demo(&ep, &kind).await
        }
    }
}

/// 启动 master loop
///
/// **conversation_id 为 Some 时**：走 DB 持久化——由调用方创建 conversation 并传入 id，
/// agent 层不负责创建。生产调用链：前端 → gateway 创建 conversation → 一边发任务给
/// agent（传 id），一边直接返回 id 给前端。
///
/// **conversation_id 为 None 时**：纯内存模式——不做任何持久化，不连 DB，
/// 适合本地调试和快速验证。Session 用 `new_in_memory` 初始化。
pub async fn run_loop(
    cfg: &AppConfig,
    conversation_id: Option<i64>,
    user_input: &str,
    max_turns: usize,
) -> anyhow::Result<()> {
    // 1. 构造 Provider / Hook 引擎（CLI 走 env 端点，不连 DB；registry 按模式在分支内装配）
    let ep = provider::endpoint_from_env();
    let provider = provider::build_provider_from_endpoint(&ep)?;
    let hooks = build_hooks();

    // 2. 根据 conversation_id 是否存在分两条路径
    let outcome = match conversation_id {
        Some(conv_id) => {
            // ── DB 持久化模式 ──
            let (engine, mut session) = build_persistent_engine(
                cfg, provider, hooks, conv_id, max_turns, true,
            )
            .await?;
            engine.run(&mut session, user_input).await?
        }
        None => {
            // ── 纯内存模式（不连 DB，不持久化） ──
            let mut registry = build_registry(cfg, None);
            // 技能装配（启用时：内置种子落盘 + 扫描 + 注册 activate_skill；失败不阻断）
            let skills = build_skills(cfg, &mut registry, None, 1).await?;
            // 上下文配置（AgentConfig → ContextConfig，plan 03 步骤 5 映射约定）
            let ctx_cfg = context::ContextConfig {
                base_prompt: MASTER_SYSTEM_PROMPT.to_string(),
                compaction_threshold: cfg.agent.compaction_threshold,
                max_warm_records: cfg.agent.max_warm_records,
                tool_output_max_bytes: cfg.agent.tool_output_max_bytes,
                skills,
            };
            let session_config = session::SessionConfig {
                system_prompt: MASTER_SYSTEM_PROMPT.to_string(),
                workspace_root: PathBuf::from(&cfg.agent.workspace),
                max_turns,
                max_cost_cny: cfg.agent.max_cost_cny,
                tool_timeout_secs: cfg.agent.tool_timeout_secs,
                compaction_threshold: cfg.agent.compaction_threshold,
                ..Default::default()
            };
            let mut session = session::Session::new_in_memory(session_config, 1, 1);
            session.ensure_workspace().await?;

            // 纯内存模式用 NoopSink——丢弃所有事件
            let sink = Arc::new(provider::NoopSink);

            let engine = loop_engine::LoopEngine::new(
                provider, registry, hooks, None, sink, ctx_cfg,
            );
            engine.run(&mut session, user_input).await?
        }
    };

    // 3. 输出结果
    print_outcome(outcome);
    Ok(())
}

/// 装配持久化模式的运行组件（provider/registry/hooks/ctx/session/sink/engine）
///
/// `mark_running` 为 true 时入口处同步 `chat_conversations.status = running`（run 入口使用）；
/// resume 入口传 false，避免在状态校验前误标 running。
///
/// registry 在内部装配（记忆工具注入 DB 连接），调用方无需构造。
async fn build_persistent_engine(
    cfg: &AppConfig,
    provider: Box<dyn provider::LlmProvider>,
    hooks: hook::HookEngine,
    conversation_id: i64,
    max_turns: usize,
    mark_running: bool,
) -> anyhow::Result<(loop_engine::LoopEngine, session::Session)> {
    let db = crate::shared::db::connector::connect(&cfg.database).await?;
    let ctx = crate::agent::store::ConversationContext::new(db.clone(), conversation_id).await?;
    let mut registry = build_registry(cfg, Some(db.clone()));

    // 解析 conversation 绑定的 agent 定义（ADR-031 §12.3；无绑定/解析失败 → None 走现状装配）
    let agent_def = resolve_agent_for_conversation(&ctx).await?;

    // 装配期基线：agent 绑定优先覆盖 system_prompt / budget，否则会话现状
    let base_prompt = match &agent_def {
        Some(def) if !def.meta.system_prompt.trim().is_empty() => format!(
            "{MASTER_SYSTEM_PROMPT}\n\n# 用户自定义指令\n{}",
            def.meta.system_prompt
        ),
        _ => MASTER_SYSTEM_PROMPT.to_string(),
    };
    let max_turns = agent_def
        .as_ref()
        .and_then(|d| (d.meta.max_turns > 0).then_some(d.meta.max_turns as usize))
        .unwrap_or(max_turns);
    let max_cost_cny = agent_def
        .as_ref()
        .and_then(|d| (d.meta.max_cost_cny > 0.0).then_some(d.meta.max_cost_cny))
        .unwrap_or(cfg.agent.max_cost_cny);

    let session_config = session::SessionConfig {
        system_prompt: base_prompt.clone(),
        workspace_root: PathBuf::from(&cfg.agent.workspace),
        max_turns,
        max_cost_cny,
        tool_timeout_secs: cfg.agent.tool_timeout_secs,
        compaction_threshold: cfg.agent.compaction_threshold,
        ..Default::default()
    };
    let mut session = session::Session::new(
        session_config,
        conversation_id,
        ctx.tenant_id(),
        ctx.user_id(),
    );
    session.ensure_workspace().await?;

    if mark_running {
        ctx.update_status("running", 0, 0.0).await?;
    }

    // 技能装配：agent 绑定 → 先把绑定 skill 物化进沙箱再构建 SkillManager；否则按租户全量
    let skills = match &agent_def {
        Some(def) if !def.skills.is_empty() => {
            let materialized =
                external::agentdef::materialize_skills(&session.workspace, &def.skills).await?;
            build_skills_for_bound(cfg, &mut registry, materialized).await?
        }
        _ => build_skills(cfg, &mut registry, Some(&db), ctx.tenant_id()).await?,
    };

    // 构造 RedisStreamSink——流式事件发布到 redis pub/sub
    let redis_pool = redis_connector::create_pool(&cfg.redis)?;
    let sink: Arc<dyn provider::StreamEventSink> = Arc::new(provider::RedisStreamSink::new(
        redis_pool,
        conversation_id,
        session.id.clone(),
    ));

    // 旧 ArtifactSink 三段式产物事件机制已废弃（ADR-028 取代 ADR-013，决策 4）：
    // 不再按 tenant 规则装配旁路装饰器，直接使用 RedisStreamSink——省旁路 channel send
    // 与增量解析开销；旧代码与 agent_artifact_rules 数据保留，未来可回退。

    // 上下文配置（AgentConfig → ContextConfig，plan 03 步骤 5 映射约定）
    let ctx_cfg = context::ContextConfig {
        base_prompt,
        compaction_threshold: cfg.agent.compaction_threshold,
        max_warm_records: cfg.agent.max_warm_records,
        tool_output_max_bytes: cfg.agent.tool_output_max_bytes,
        skills,
    };
    let mut engine = loop_engine::LoopEngine::new(provider, registry, hooks, Some(ctx), sink, ctx_cfg);
    if cfg.agent.mcp_enable {
        // None = 无 agent 绑定 → 保留 tenant 全量装配（后向兼容存量会话）
        let bound = agent_def.as_ref().map(|def| def.mcps.clone());
        engine.enable_mcp(cfg, bound);
    }
    Ok((engine, session))
}

// ── 装配期整合（ADR-031）：conversation → agent 定义解析 ─────────────────────

/// 解析 conversation 绑定的 agent 定义（ADR-031 §12.3）
///
/// - `conversation.agent_id` 为空 → `Ok(None)`（走现状装配，后向兼容存量会话）；
/// - agent 定义被禁用/软删 → `Ok(None)`（降级现状）；
/// - `resolve_def` 出错 → warn 并 `Ok(None)`（装配失败降级不阻断 agent-loop 启动）。
async fn resolve_agent_for_conversation(
    ctx: &store::ConversationContext,
) -> anyhow::Result<Option<crate::shared::schema::agent::AgentDef>> {
    let Some(agent_id) = ctx.agent_id() else {
        return Ok(None);
    };
    match external::agentdef::resolve_def(ctx.db(), agent_id).await {
        Ok(def) => Ok(def),
        Err(e) => {
            tracing::warn!(agent_id, error = %e, "agent 定义解析失败，装配降级为无绑定");
            Ok(None)
        }
    }
}

/// 会话级运行时装配决策（ADR-032）。`agent_def = None` 表示未绑定/降级为现状。
pub(crate) struct AgentRuntimeCfg {
    /// 解析到的 agent 定义（None = 未绑定或降级，走现状装配）
    pub agent_def: Option<crate::shared::schema::agent::AgentDef>,
    /// 最终 base 系统提示词
    pub base_prompt: String,
    /// 轮次上限（0 = 无限制
    pub max_turns: usize,
    /// 成本上限（元，0 = 无限制）
    pub max_cost_cny: f64,
    /// 模型选择（ADR-033 决策 5）：Some = 显式指定 model_id；None = is_default 兜底
    pub model_id: Option<i64>,
}

/// 解析会话运行时装配决策（worker 在线链路主链路装配源）。
///
/// 模型优先级（ADR-032 决策 3 修订 + ADR-033 决策 5/6，model 改为 model_id）：
///   `conversation.model_id` 显式非 0 → `Some(conversation.model_id)`（**最高优先级**，覆盖绑定 agent）
///   否则绑定且 agent.model_id 非空 → `Some(agent.model_id)`
///   否则绑定但 agent.model_id 为空 → `Err`（强约束，不静默回退）
///   未绑定 → conversation.model_id 非空 → `Some`；否则 `None`（交由 is_default 兜底）。
///
/// 归属门禁（深路径权威校验，与 create 的 API 校验构成双层保险）：
/// 绑定 agent 必须 `meta.tenant_id == ctx.tenant_id()`（agent 为租户级资产，同租户任意用户可用）；
/// 不符 → 警告并降级为未绑定（保证会话可跑，仅空 model_id 属产品过错升为 Err）。
pub(crate) async fn resolve_runtime_cfg(
    ctx: &store::ConversationContext,
    default_max_turns: usize,
    default_max_cost_cny: f64,
) -> anyhow::Result<AgentRuntimeCfg> {
    let unbound = |model_id: Option<i64>| AgentRuntimeCfg {
        agent_def: None,
        base_prompt: MASTER_SYSTEM_PROMPT.to_string(),
        max_turns: default_max_turns,
        max_cost_cny: default_max_cost_cny,
        model_id,
    };
    // 未绑定且 conversation 显式绑定了 model_id → 覆盖；0 = 未绑定 → None（is_default 兜底）
    let conv_model_id = || (ctx.model_id() != 0).then(|| ctx.model_id());

    let Some(agent_id) = ctx.agent_id() else {
        return Ok(unbound(conv_model_id()));
    };

    // 解析 agent 定义（resolve_def 内置禁用/软删降级为 None）
    let def = match external::agentdef::resolve_def(ctx.db(), agent_id).await {
        Ok(def) => def,
        Err(e) => {
            tracing::warn!(agent_id, error = %e, "agent 定义解析失败，装配降级为无绑定");
            None
        }
    };

    let Some(def) = def else {
        // 禁用/软删/解析失败 → 视同未绑定，但 model 仍按 conversation.model_id
        return Ok(unbound(conv_model_id()));
    };

    // 归属加固（worker 权威门禁）：租户不符 → 警告并降级未绑定（agent 为租户级资产，同租户任意用户可用）
    let owned = def.meta.tenant_id.0 == ctx.tenant_id();
    if !owned {
        tracing::warn!(
            agent_id,
            tenant_id = def.meta.tenant_id.0,
            owner_user_id = def.meta.owner_user_id.0,
            "agent 归属不符，装配降级为无绑定"
        );
        return Ok(unbound(conv_model_id()));
    }

    // base_prompt 合成：MASTER + 追加 agent custom_system_prompt（对齐既有 build_persistent_engine）
    let base_prompt = if def.meta.system_prompt.trim().is_empty() {
        MASTER_SYSTEM_PROMPT.to_string()
    } else {
        format!(
            "{MASTER_SYSTEM_PROMPT}\n\n# 用户自定义指令\n{}",
            def.meta.system_prompt
        )
    };

    // 模型选择优先级（ADR-032 决策 3 修订：conversation 最高，覆盖绑定 agent）：
    //   conversation.model_id 显式非 0 → 采用会话模型（覆盖绑定 agent）
    //   否则 agent 绑定且 model_id 非空 → 采用 agent 模型
    //   否则绑定但 model_id 为空 → 强约束报错（不静默回退），除非 conversation 已显式指定
    let model_id = match conv_model_id() {
        Some(conv) => Some(conv),
        None => {
            if def.meta.model_id.0 == 0 {
                anyhow::bail!("agent {agent_id} model_id 为空（未绑定具体模型），无法装配");
            }
            Some(def.meta.model_id.0)
        }
    };

    // 在移动 def 前克隆派生预算值
    let max_turns = if def.meta.max_turns > 0 {
        def.meta.max_turns as usize
    } else {
        default_max_turns
    };
    let max_cost_cny = if def.meta.max_cost_cny > 0.0 {
        def.meta.max_cost_cny
    } else {
        default_max_cost_cny
    };

    Ok(AgentRuntimeCfg {
        agent_def: Some(def),
        base_prompt,
        max_turns,
        max_cost_cny,
        model_id,
    })
}

/// 恢复挂起的 run（演进重构步骤 5）
///
/// 决策经 `agent_resume_decisions` 表提交后，按持久化模式重跑 run 主流程
/// （checkpoint 恢复 → 消费决策 → replay 挂起调用 → 继续 step loop）。
pub async fn resume_loop(
    cfg: &AppConfig,
    conversation_id: i64,
    decisions: Vec<ResumeDecision>,
) -> anyhow::Result<()> {
    let ep = provider::endpoint_from_env();
    let provider = provider::build_provider_from_endpoint(&ep)?;
    let hooks = build_hooks();

    let (engine, mut session) = build_persistent_engine(
        cfg,
        provider,
        hooks,
        conversation_id,
        cfg.agent.max_turns,
        false,
    )
    .await?;
    let outcome = engine.resume(&mut session, &decisions).await?;
    print_outcome(outcome);
    Ok(())
}

/// 构造工具注册表（内置工具集）
///
/// `db` 为记忆工具注入（持久化模式传入连接；纯内存模式传 None）。
fn build_registry(cfg: &AppConfig, db: Option<DatabaseConnection>) -> tool::ToolRegistry {
    let mut registry = tool::ToolRegistry::new();
    let deno_path = PathBuf::from(&cfg.agent.deno_path);
    let python_path = PathBuf::from(&cfg.agent.python_path);
    tool::builtin::register_builtin_tools(
        &mut registry,
        &deno_path,
        &python_path,
        db,
        cfg.agent.searxng_url.clone(),
        cfg.agent.tool_output_max_bytes,
    );
    registry
}

/// 知识库检索工具装配（ADR-064）。
///
/// 返回 true 表示已注册 kb_search（白名单非空）；false 表示该 agent 无关联
/// 知识库，不注册（门禁第 1 层：未关联的工具不可见）。
pub(crate) async fn assemble_kb_search(
    cfg: &AppConfig,
    db: &DatabaseConnection,
    tenant_id: i64,
    agent_id: i64,
    registry: &mut tool::ToolRegistry,
) -> anyhow::Result<bool> {
    let kb_cfg = cfg
        .kb
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("[kb] 配置段缺失"))?
        .clone();
    let provider = crate::shared::kb::embedding::from_config(&kb_cfg)?;
    let service = std::sync::Arc::new(crate::shared::kb::service::build_service(
        db.clone(),
        provider,
        kb_cfg.clone(),
        cfg.llm.as_ref().and_then(|k| k.private_key_pem.clone()),
    )?);
    let allowed = service.allowed_kb_ids(tenant_id, agent_id).await?;
    if allowed.is_empty() {
        return Ok(false);
    }
    registry.register(std::sync::Arc::new(
        crate::agent::tool::builtin::kb_search::KbSearchTool::new(
            service,
            agent_id,
            kb_cfg.search_top_k,
        ),
    ));
    tracing::info!(agent_id, kb_count = allowed.len(), "kb_search 工具已装配");
    Ok(true)
}

/// 装配技能组件（plan 08 步骤 6）
///
/// - `skill_enable == false` → 返回 None（行为与现状一致，不注入 catalog、不注册工具）
/// - 启用时：内置种子幂等落盘 → 汇总技能（目录 + DB 租户）→ 注册 activate_skill 工具
/// - 装配失败仅 warn 并返回 None（技能是增强能力，不阻断 agent 启动）
pub(crate) async fn build_skills(
    cfg: &AppConfig,
    registry: &mut tool::ToolRegistry,
    db: Option<&sea_orm::DatabaseConnection>,
    tenant_id: i64,
) -> anyhow::Result<Option<Arc<external::skill::SkillManager>>> {
    if !cfg.agent.skill_enable {
        return Ok(None);
    }
    let skills_root = PathBuf::from(&cfg.agent.skills_dir);
    match external::skill::build_manager(
        db,
        tenant_id,
        &skills_root,
        cfg.agent.skill_max_catalog,
    )
    .await
    {
        Ok(manager) => {
            manager.register_activator(registry);
            manager.register_skill_script(registry);
            Ok(Some(manager))
        }
        Err(e) => {
            tracing::warn!("技能装配失败，跳过（{e}）");
            Ok(None)
        }
    }
}

/// 装配绑定形态的技能组件（ADR-031 §12.3）：直接以已物化进沙箱的 skill 元数据构建 SkillManager。
///
/// 不扫 tenant 全量——装配来源是调用方传入的 `materialized` 集合（沙箱 base_dir）。
/// 语义与 `build_skills` 对齐：skill_enable 关闭 → None；失败仅 warn 不阻断。
pub(crate) async fn build_skills_for_bound(
    cfg: &AppConfig,
    registry: &mut tool::ToolRegistry,
    materialized: Vec<crate::shared::schema::skill::SkillMeta>,
) -> anyhow::Result<Option<Arc<external::skill::SkillManager>>> {
    if !cfg.agent.skill_enable {
        return Ok(None);
    }
    let manager = Arc::new(external::skill::SkillManager::new(
        materialized,
        cfg.agent.skill_max_catalog,
    ));
    manager.register_activator(registry);
    manager.register_skill_script(registry);
    Ok(Some(manager))
}

/// 构造 Hook 引擎（审计 + 死循环检测）
fn build_hooks() -> hook::HookEngine {
    let mut hooks = hook::HookEngine::new();
    hooks.register(Arc::new(hook::AuditHook));
    hooks.register(Arc::new(hook::DoomLoopHook::new(10, 5)));
    hooks
}

/// 输出 loop 结果到终端（CLI 占位输出，`coding-rule.md` §3 豁免 println!）
fn print_outcome(outcome: loop_engine::LoopOutcome) {
    match outcome {
        loop_engine::LoopOutcome::Completed { text } => {
            println!("{text}");
        }
        loop_engine::LoopOutcome::BudgetExhausted {
            turns,
            cost_cny,
            partial,
        } => {
            tracing::warn!("预算耗尽：{turns} 轮，¥{cost_cny:.4}");
            if let Some(partial) = partial {
                println!("（部分结果）{partial}");
            }
        }
        loop_engine::LoopOutcome::Failed {
            reason,
            turns,
            cost_cny,
            partial,
        } => {
            tracing::error!("loop 失败：{reason}（{turns} 轮，¥{cost_cny:.4}）");
            println!("（失败：{reason}）");
            if let Some(p) = partial {
                println!("（部分结果）{p}");
            }
        }
        loop_engine::LoopOutcome::Suspended { text, suspended_calls } => {
            println!("（挂起）{text}");
            for sc in &suspended_calls {
                println!("  - 等待决策: {} ({})", sc.tool_name, sc.tool_use_id);
            }
            println!("使用 `mas agent resume` 提交决策后继续");
        }
        loop_engine::LoopOutcome::Stopped { partial } => {
            // CLI 路径不装配 cancel（ADR-025 范围限定），但 Stopped 是枚举成员——
            // 编译期穷尽匹配必须覆盖；展示语义对齐 BudgetExhausted 的部分结果模式。
            println!("（已停止）");
            if let Some(p) = partial {
                println!("（部分结果）{p}");
            }
        }
    }
}

// ════════════════════════════════════════════════════════════════
// 挂起恢复决策类型（演进重构步骤 5）
// ════════════════════════════════════════════════════════════════

/// 恢复决策动作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeAction {
    /// 恢复执行
    Resume,
    /// 取消挂起调用
    Cancel,
}

impl ResumeAction {
    /// DB 存储字符串
    pub fn to_db_str(&self) -> &'static str {
        match self {
            ResumeAction::Resume => "resume",
            ResumeAction::Cancel => "cancel",
        }
    }

    /// 从 DB 字符串解析（未知值返回 None）
    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "resume" => Some(ResumeAction::Resume),
            "cancel" => Some(ResumeAction::Cancel),
            _ => None,
        }
    }
}

/// 恢复模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeMode {
    /// 以原参数重新执行挂起工具
    Replay,
    /// 用决策 value 作为工具结果注入
    UseResult,
    /// 将决策转交工具处理（预留，本期未实现）
    PassToTool,
}

impl ResumeMode {
    /// DB 存储字符串
    pub fn to_db_str(&self) -> &'static str {
        match self {
            ResumeMode::Replay => "replay",
            ResumeMode::UseResult => "use_result",
            ResumeMode::PassToTool => "pass_to_tool",
        }
    }

    /// 从 DB 字符串解析（未知值返回 None）
    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "replay" => Some(ResumeMode::Replay),
            "use_result" => Some(ResumeMode::UseResult),
            "pass_to_tool" => Some(ResumeMode::PassToTool),
            _ => None,
        }
    }
}

/// 一条挂起恢复决策（对应一个 tool_use_id）
#[derive(Debug, Clone)]
pub struct ResumeDecision {
    /// 对应挂起的工具调用 ID
    pub tool_use_id: String,
    /// 动作：恢复 / 取消
    pub action: ResumeAction,
    /// 恢复模式
    pub mode: ResumeMode,
    /// use_result 时的决策结果内容（pass_to_tool 预留）
    pub value: Option<serde_json::Value>,
}

/// Agent 子命令（由 cli/agent.rs 通过 clap 派生后传入）
///
/// 独立定义在此处而非 cli/agent.rs，是为了让 `agent::run` 不依赖 clap 类型，
/// 测试和内部调用可直接构造此枚举发起 agent loop。
#[derive(Debug)]
pub enum AgentCommand {
    /// 启动 master loop 执行任务
    Run {
        /// 关联的 Conversation ID（可选，不传则纯内存模式）
        conversation_id: Option<i64>,
        /// 用户输入的任务描述
        input: String,
        /// 最大轮次
        max_turns: usize,
    },
    /// 恢复挂起的 run（提交决策后按持久化模式重跑，演进重构步骤 5）
    Resume {
        /// 挂起的 Conversation ID
        conversation_id: i64,
        /// 提交的恢复决策（可多个，按 tool_use_id 幂等）
        decisions: Vec<ResumeDecision>,
    },
    /// Provider 验证 demo（保留）
    Demo {
        /// demo 类型：chat / tool / structured
        kind: String,
    },
}
