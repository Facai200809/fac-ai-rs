use clap::{Parser, Subcommand};

mod agent;

#[cfg(feature = "gateway")]
mod gateway;

#[cfg(feature = "worker")]
mod worker;

// migration 依赖 shared::db + shared::models，仅在 gateway / worker feature 下编译
#[cfg(any(feature = "gateway", feature = "worker"))]
mod migration;

mod test;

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
    #[cfg(feature = "gateway")]
    Gateway,
    /// 启动后台 Worker
    #[cfg(feature = "worker")]
    Worker,
    /// 执行数据库迁移（自动建表）
    #[cfg(any(feature = "gateway", feature = "worker"))]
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
        #[cfg(feature = "gateway")]
        Commands::Gateway => gateway::run(),
        #[cfg(feature = "worker")]
        Commands::Worker => worker::run(),
        #[cfg(any(feature = "gateway", feature = "worker"))]
        Commands::Migration => migration::run(),
        Commands::Serve => serve(),
        Commands::Test { command } => test::run(command),
    }
}

/// 启动全部服务（gateway + worker）
fn serve() -> anyhow::Result<()> {
    #[cfg(feature = "gateway")]
    crate::gateway::run()?;

    #[cfg(feature = "worker")]
    crate::worker::run()?;

    // 如果都没启用，提示用户
    #[cfg(not(any(feature = "gateway", feature = "worker")))]
    {
        eprintln!("'serve' 需要至少启用 gateway 或 worker feature");
        eprintln!("使用: cargo run --features gateway,worker -- serve");
    }

    Ok(())
}
