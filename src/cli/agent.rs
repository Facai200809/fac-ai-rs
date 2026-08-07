//! Agent CLI 子命令定义与入口

// selfcheck:ignore-coverage — 纯 clap 参数解析与转发，无可测逻辑

use clap::{Parser, Subcommand};

use crate::agent::{self, AgentCommand, ResumeAction, ResumeDecision, ResumeMode};
use crate::shared::config::loader::AppConfig;

/// Agent 子命令行参数（顶层 `mas agent` 的解析器）
///
/// 用法：
/// - `mas agent run "你的问题"` → 启动 master loop
/// - `mas agent run "问题" --conversation-id 123` → 持久化模式
/// - `mas agent resume --conversation-id 123 --tool-use-id xxx --value "答案"` → 恢复挂起的 run
/// - `mas agent demo chat` → provider 连通性验证
#[derive(Parser, Debug)]
pub struct AgentArgs {
    #[command(subcommand)]
    pub command: AgentSubCommand,
}

/// Agent 子命令枚举
#[derive(Subcommand, Debug)]
pub enum AgentSubCommand {
    /// 启动交互式验证 REPL（多轮对话 / 挂起恢复 / 状态诊断）
    Repl,
    /// 启动 master loop 执行任务
    Run {
        /// 关联的 Conversation ID（可选，不传则纯内存模式）
        #[arg(long)]
        conversation_id: Option<i64>,

        /// 用户输入的任务描述
        input: String,

        /// 最大轮次（0 = 无限制，覆盖配置）
        #[arg(long, default_value = "0")]
        max_turns: usize,
    },
    /// 恢复挂起的 run（提交决策，演进重构步骤 5）
    Resume {
        /// 挂起的 Conversation ID
        #[arg(long)]
        conversation_id: i64,

        /// 对应挂起的工具调用 ID
        #[arg(long)]
        tool_use_id: String,

        /// 恢复或取消：resume / cancel
        #[arg(long, default_value = "resume")]
        action: String,

        /// 恢复模式：replay / use_result / pass_to_tool（未实现）
        #[arg(long, default_value = "use_result")]
        mode: String,

        /// use_result 时的决策结果内容
        #[arg(long)]
        value: Option<String>,
    },
    /// Provider 验证 demo（保留）
    Demo {
        /// demo 类型：chat / tool / structured
        kind: Option<String>,
    },
}

/// Agent 子命令启动入口
///
/// 用 tokio runtime 包装异步 agent 入口，保持 CLI 层同步调用约定。
pub fn run(cfg: &AppConfig, args: AgentArgs) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let cmd = match args.command {
        AgentSubCommand::Repl => {
            return crate::cli::repl::run(cfg);
        }
        AgentSubCommand::Run {
            conversation_id,
            input,
            max_turns,
        } => AgentCommand::Run {
            conversation_id,
            input,
            max_turns,
        },
        AgentSubCommand::Resume {
            conversation_id,
            tool_use_id,
            action,
            mode,
            value,
        } => AgentCommand::Resume {
            conversation_id,
            decisions: vec![ResumeDecision {
                tool_use_id,
                action: parse_action(&action)?,
                mode: parse_mode(&mode)?,
                value: value.map(serde_json::Value::String),
            }],
        },
        AgentSubCommand::Demo { kind } => AgentCommand::Demo {
            kind: kind.unwrap_or_else(|| "chat".into()),
        },
    };
    rt.block_on(async { agent::run(cfg, cmd).await })
}

/// 解析 --action 参数为 ResumeAction（非法值报错退出）
pub(crate) fn parse_action(s: &str) -> anyhow::Result<ResumeAction> {
    ResumeAction::from_db_str(s)
        .ok_or_else(|| anyhow::anyhow!("未知的 --action：{s}（支持 resume / cancel）"))
}

/// 解析 --mode 参数为 ResumeMode（非法值报错退出）
pub(crate) fn parse_mode(s: &str) -> anyhow::Result<ResumeMode> {
    ResumeMode::from_db_str(s)
        .ok_or_else(|| anyhow::anyhow!("未知的 --mode：{s}（支持 replay / use_result / pass_to_tool）"))
}
