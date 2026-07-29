use clap::{Parser, Subcommand};
use mas::{run_agent, run_serve, shared};

#[cfg(feature = "gateway")]
use mas::run_gateway;

#[cfg(feature = "worker")]
use mas::run_worker;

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
    /// 启动全部服务（gateway + worker）
    Serve,
}

fn main() -> anyhow::Result<()> {
    shared::trace::logging::init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Agent => run_agent(),
        #[cfg(feature = "gateway")]
        Commands::Gateway => run_gateway(),
        #[cfg(feature = "worker")]
        Commands::Worker => run_worker(),
        Commands::Serve => run_serve(),
    }
}
