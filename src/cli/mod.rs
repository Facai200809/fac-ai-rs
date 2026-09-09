use clap::{Parser, Subcommand};
use std::path::PathBuf;

use crate::shared::config::loader::AppConfig;

mod admin;
mod agent;
mod doc_mcp_server;
mod gateway;
mod gen_doc;
/// MCP 管理命令（pub(crate)：parse_transport 需供 test/unit/mcp_cli_transport 单测）
pub(crate) mod mcp;
mod migration;
/// REPL 交互循环（pub(crate)：render_stream_event 需供 test/unit 单测）
pub(crate) mod repl;
mod skill;
mod test;
mod worker;

#[derive(Parser)]
#[command(name = "fac", about = "FacAI - 智能体工厂")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// 启动 Agent CLI 交互（支持 run / demo 子命令）
    Agent {
        #[command(subcommand)]
        command: agent::AgentSubCommand,
    },
    /// 启动 HTTP Gateway 服务
    Gateway,
    /// 启动后台 Worker
    Worker,
    /// 执行数据库迁移（版本化建表/改表）
    Migration,
    /// 后台用户管理（创建超级管理员等）
    Admin {
        #[command(subcommand)]
        command: admin::AdminCommand,
    },
    /// 启动全部服务（gateway + worker）
    Serve,
    /// 运行测试套件
    Test {
        #[command(subcommand)]
        command: test::TestCommand,
    },
    /// Skill 管理（list / install / remove / audit）
    Skill {
        #[command(subcommand)]
        command: skill::SkillSubCommand,
    },
    /// MCP server 管理（list / add / remove / enable / disable / inspect）
    Mcp {
        #[command(subcommand)]
        command: mcp::McpSubCommand,
    },
    /// 生成 OpenAPI 文档（默认输出 openapi.yaml，可用 -o 指定路径/格式）
    GenDoc {
        /// 输出文件路径，扩展名 .yaml/.yml 输出 YAML，.json 输出 JSON
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// 启动 Doc MCP 服务（gateway 接口文档 MCP，ADR-029）
    DocMcpServer,
}

/// 解析命令行参数并分发到对应模块。
///
/// 配置由入口（main.rs）加载校验后传入，子命令不再自行读文件（coding-rule §7）。
pub fn run(cfg: AppConfig) -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Agent { command } => agent::run(&cfg, agent::AgentArgs { command }),
        Commands::Gateway => gateway::run(&cfg),
        Commands::Worker => worker::run(&cfg),
        Commands::Migration => migration::run(&cfg),
        Commands::Admin { command } => admin::run(command, &cfg),
        Commands::Serve => serve(&cfg),
        Commands::Test { command } => test::run(command),
        Commands::Skill { command } => skill::run(&cfg, skill::SkillArgs { command }),
        Commands::Mcp { command } => mcp::run(&cfg, mcp::McpArgs { command }),
        Commands::GenDoc { output } => gen_doc::run(&cfg, output),
        Commands::DocMcpServer => doc_mcp_server::run(&cfg),
    }
}

/// 启动全部服务（gateway + worker）
fn serve(cfg: &AppConfig) -> anyhow::Result<()> {
    crate::gateway::run(cfg)?;
    crate::worker::run(cfg)?;
    Ok(())
}
