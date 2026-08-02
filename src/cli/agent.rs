use crate::shared::config::loader::AppConfig;

/// Agent 子命令启动入口
///
/// 用 tokio runtime 包装异步 agent 入口，保持 CLI 层同步调用约定。
/// `demo` 参数选择验证场景：chat / tool / structured。
pub fn run(cfg: &AppConfig, demo: Option<String>) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async { crate::agent::run(cfg, demo).await })
}
