use clap::{Parser, Subcommand};

mod agent;
mod gateway;
mod migration;
mod test;
mod worker;

#[derive(Parser)]
#[command(name = "mas", about = "MAS - 多智能体平台")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// 启动 Agent CLI 交互
    Agent,
    /// 启动 HTTP Gateway 服务
    Gateway,
    /// 启动后台 Worker
    Worker,
    /// 执行数据库迁移（自动建表）
    Migration,
    /// 启动全部服务（gateway + worker）
    Serve,
    /// 运行测试套件
    Test {
        #[command(subcommand)]
        command: test::TestCommand,
    },
}

/// 解析命令行参数并分发到对应模块
pub fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Agent => agent::run(),
        Commands::Gateway => gateway::run(),
        Commands::Worker => worker::run(),
        Commands::Migration => migration::run(),
        Commands::Serve => serve(),
        Commands::Test { command } => test::run(command),
    }
}

/// 启动全部服务（gateway + worker）
fn serve() -> anyhow::Result<()> {
    crate::gateway::run()?;
    crate::worker::run()?;
    Ok(())
}
