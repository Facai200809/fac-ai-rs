//! Agent 核心运行时——Master Loop
//!
//! 架构：
//! - LoopEngine：tool-use 状态机核心循环
//! - Provider：LLM 推理抽象层
//! - ToolRegistry：工具注册与查找
//! - HookEngine：工具调用拦截/审计
//! - Session：会话状态与预算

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
/// Master Loop 引擎（步骤 6）：reason → tool → feedback 状态机核心循环
pub mod loop_engine;

use std::path::PathBuf;
use std::sync::Arc;

use crate::shared::config::loader::AppConfig;
use crate::shared::redis::connector as redis_connector;

/// Master loop 的 system prompt
const MASTER_SYSTEM_PROMPT: &str = "\
你是一个通用任务智能体。你可以使用工具完成用户的任务。\n\
\n\
可用工具包括：\n\
- run_script：执行 TypeScript 脚本处理数据（大数据分析、计算、转换）\n\
- read_data / write_data：读写 workspace 文件\n\
- web_search / web_fetch：搜索和抓取网络信息\n\
- memory_read / memory_write：读写持久记忆\n\
- http_request：发起 HTTP 请求\n\
- finish：任务完成后调用（附带总结）\n\
- ask_user：缺少必要信息时向用户提问\n\
\n\
原则：\n\
1. 大数据处理用 run_script，不要试图全量读入\n\
2. 任务完成后必须调用 finish\n\
3. 缺少必要信息时调用 ask_user 而非猜测\n\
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
        AgentCommand::Demo { kind } => provider::run_demo(&cfg.agent.llm, &kind).await,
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
    // 1. 构造 Provider
    let provider = provider::build_provider(&cfg.agent.llm)?;

    // 2. 构造工具注册表
    //    workspace 不再在构造时传入，运行时从 ToolContext 动态获取
    let mut registry = tool::ToolRegistry::new();
    let deno_path = PathBuf::from(&cfg.agent.deno_path);
    tool::builtin::register_builtin_tools(&mut registry, &deno_path);

    // 3. 构造 Hook 引擎
    let mut hooks = hook::HookEngine::new();
    hooks.register(Arc::new(hook::AuditHook));
    hooks.register(Arc::new(hook::DoomLoopHook::new(10, 5)));

    // 4. 根据 conversation_id 是否存在分两条路径
    let outcome = match conversation_id {
        Some(conv_id) => {
            // ── DB 持久化模式 ──
            let db = crate::shared::db::connector::connect(&cfg.database).await?;
            let ctx = crate::agent::store::ConversationContext::new(db, conv_id).await?;
            ctx.update_status("running", 0, 0.0).await?;

            let session_config = session::SessionConfig {
                system_prompt: MASTER_SYSTEM_PROMPT.to_string(),
                workspace_root: PathBuf::from(&cfg.agent.workspace),
                max_turns,
                max_cost_usd: cfg.agent.max_cost_usd,
                tool_timeout_secs: cfg.agent.tool_timeout_secs,
                ..Default::default()
            };
            let mut session = session::Session::new(
                session_config,
                conv_id,
                ctx.tenant_id(),
                ctx.user_id(),
            );
            session.ensure_workspace().await?;

            // 构造 RedisStreamSink——流式事件发布到 redis pub/sub
            let redis_pool = redis_connector::create_pool(&cfg.redis)?;
            let sink = Arc::new(provider::RedisStreamSink::new(
                redis_pool,
                conv_id,
                session.id.clone(),
            ));

            let engine = loop_engine::LoopEngine::new(
                provider, registry, hooks, Some(ctx), sink,
            );
            engine.run(&mut session, user_input).await?
        }
        None => {
            // ── 纯内存模式（不连 DB，不持久化） ──
            let session_config = session::SessionConfig {
                system_prompt: MASTER_SYSTEM_PROMPT.to_string(),
                workspace_root: PathBuf::from(&cfg.agent.workspace),
                max_turns,
                max_cost_usd: cfg.agent.max_cost_usd,
                tool_timeout_secs: cfg.agent.tool_timeout_secs,
                ..Default::default()
            };
            let mut session = session::Session::new_in_memory(session_config, 1, 1);
            session.ensure_workspace().await?;

            // 纯内存模式用 NoopSink——丢弃所有事件
            let sink = Arc::new(provider::NoopSink);

            let engine = loop_engine::LoopEngine::new(
                provider, registry, hooks, None, sink,
            );
            engine.run(&mut session, user_input).await?
        }
    };

    // 5. 输出结果
    match outcome {
        loop_engine::LoopOutcome::Completed { text } => {
            println!("{text}");
        }
        loop_engine::LoopOutcome::BudgetExhausted {
            turns,
            cost_usd,
            partial,
        } => {
            tracing::warn!("预算耗尽：{turns} 轮，${cost_usd:.4}");
            if let Some(partial) = partial {
                println!("（部分结果）{partial}");
            }
        }
        loop_engine::LoopOutcome::Suspended { text, suspended_calls } => {
            println!("（挂起）{text}");
            for sc in &suspended_calls {
                println!("  - 等待决策: {} ({})", sc.tool_name, sc.tool_use_id);
            }
            println!("使用 `mas agent resume` 提交决策后继续");
        }
    }

    Ok(())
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
    /// Provider 验证 demo（保留）
    Demo {
        /// demo 类型：chat / tool / structured
        kind: String,
    },
}
