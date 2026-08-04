//! Agent CLI 子命令定义与入口

// selfcheck:ignore-coverage — 纯 clap 参数解析与转发，无可测逻辑

use clap::{Parser, Subcommand};

use crate::agent::{self, AgentCommand};
use crate::shared::config::loader::AppConfig;

/// Agent 子命令行参数（顶层 `mas agent` 的解析器）
///
/// 用法：
/// - `mas agent run "你的问题"` → 启动 master loop
/// - `mas agent run "问题" --conversation-id 123` → 持久化模式
/// - `mas agent demo chat` → provider 连通性验证
#[derive(Parser, Debug)]
pub struct AgentArgs {
    #[command(subcommand)]
    pub command: AgentSubCommand,
}

/// Agent 子命令枚举
#[derive(Subcommand, Debug)]
pub enum AgentSubCommand {
    /// 启动 master loop 执行任务
    Run {
        /// 关联的 Conversation ID（可选，不传则纯内存模式）
        #[arg(long)]
        conversation_id: Option<i64>,

        /// 用户输入的任务描述
        input: String,

        /// 最大轮次（覆盖配置）
        #[arg(long, default_value = "50")]
        max_turns: usize,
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
        AgentSubCommand::Run {
            conversation_id,
            input,
            max_turns,
        } => AgentCommand::Run {
            conversation_id,
            input,
            max_turns,
        },
        AgentSubCommand::Demo { kind } => AgentCommand::Demo {
            kind: kind.unwrap_or_else(|| "chat".into()),
        },
    };
    rt.block_on(async { agent::run(cfg, cmd).await })
}
