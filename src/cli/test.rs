use clap::Subcommand;
use std::process::Command;

/// 测试子命令
#[derive(Subcommand)]
pub enum TestCommand {
    /// 运行单元测试（src 内的 #[cfg(test)] 模块）
    Unit,
    /// 运行集成测试（tests/ 目录下的测试）
    Integration,
    /// 运行端到端测试（需要 gateway、worker feature）
    E2e,
    /// 运行临时 / 草稿测试（被 #[ignore] 标记的用例）
    Tmp,
}

impl TestCommand {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Unit => "unit",
            Self::Integration => "integration",
            Self::E2e => "e2e",
            Self::Tmp => "tmp",
        }
    }

    /// 传递给 `cargo test` 的参数
    fn cargo_args(&self) -> Vec<&'static str> {
        match self {
            Self::Unit => vec!["--lib", "--bins"],
            Self::Integration => vec!["--tests"],
            Self::E2e => vec!["--features", "gateway,worker", "--test", "e2e"],
            Self::Tmp => vec!["--lib", "--", "--ignored"],
        }
    }
}

/// 执行测试套件
pub fn run(cmd: TestCommand) -> anyhow::Result<()> {
    let kind = cmd.as_str();
    let args = cmd.cargo_args();

    tracing::info!("运行 {kind} 测试...");

    let status = Command::new(env!("CARGO")).arg("test").args(&args).status()?;

    if !status.success() {
        anyhow::bail!("{kind} 测试失败");
    }

    Ok(())
}
