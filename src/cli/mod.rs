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

    // 配置加载后、任何策略清单被读取前注入覆盖（无 [policy] 段时回退硬编码默认）。
    crate::shared::policy::init(cfg.policy.as_ref());

    init_snowflake_per_role(&cfg, &cli.command);

    match cli.command {
        Commands::Agent { command } => agent::run(&cfg, agent::AgentArgs { command }),
        Commands::Gateway => gateway::run(&cfg),
        Commands::Worker => worker::run(&cfg),
        Commands::Migration => migration::run(&cfg),
        Commands::Admin { command } => admin::run(command, &cfg),
        Commands::Test { command } => test::run(command),
        Commands::Skill { command } => skill::run(&cfg, skill::SkillArgs { command }),
        Commands::Mcp { command } => mcp::run(&cfg, mcp::McpArgs { command }),
        Commands::GenDoc { output } => gen_doc::run(&cfg, output),
        Commands::DocMcpServer => doc_mcp_server::run(&cfg),
    }
}

/// worker 相对配置 node_id 的偏移量（保证与 gateway 的 ID 位组不同，见 ADR-050）。
///
/// rs-snowflake 位布局 `id = last_time_millis<<22 | machine<<17 | node<<12 | idx`，
/// 若 gateway 与 worker 两个独立进程共用相同 machine/node_id，各自 idx 撞同值即产出相同
/// ID，落库触发 `chat_messages_pkey` 主键冲突（偶发 500）。偏移后两者 node 位不同即永不碰撞。
const WORKER_NODE_OFFSET: i32 = 8;

/// 按子命令角色初始化全局雪花 ID 生成器。
///
/// `init_snowflake` 底层是 `OnceLock::set`，第二次调用静默失败，故只能在进程内调用一次，
/// 且必须在此处按角色区分（main.rs 不再初始化）。
fn init_snowflake_per_role(cfg: &AppConfig, command: &Commands) {
    let (machine_id, node_id) = match command {
        Commands::Worker => (
            cfg.system.snowflake_machine_id,
            (cfg.system.snowflake_node_id + WORKER_NODE_OFFSET).rem_euclid(32),
        ),
        // gateway 及其余命令保持配置值，与历史数据一致
        _ => (cfg.system.snowflake_machine_id, cfg.system.snowflake_node_id),
    };
    crate::shared::models::base::init_snowflake(machine_id, node_id);
}
