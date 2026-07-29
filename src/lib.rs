pub mod agent;
pub mod shared;

#[cfg(feature = "gateway")]
pub mod gateway;

#[cfg(feature = "worker")]
pub mod worker;

/// 启动 Agent CLI 交互
pub fn run_agent() -> anyhow::Result<()> {
    agent::run()
}

/// 启动 HTTP Gateway 服务
#[cfg(feature = "gateway")]
pub fn run_gateway() -> anyhow::Result<()> {
    gateway::run()
}

/// 启动后台 Worker
#[cfg(feature = "worker")]
pub fn run_worker() -> anyhow::Result<()> {
    worker::run()
}

/// 启动全部服务（gateway + worker）
pub fn run_serve() -> anyhow::Result<()> {
    #[cfg(feature = "gateway")]
    gateway::run()?;

    #[cfg(feature = "worker")]
    worker::run()?;

    // 如果都没启用，提示用户
    #[cfg(not(any(feature = "gateway", feature = "worker")))]
    {
        eprintln!("'serve' 需要至少启用 gateway 或 worker feature");
        eprintln!("使用: cargo run --features gateway,worker -- serve");
    }

    Ok(())
}
