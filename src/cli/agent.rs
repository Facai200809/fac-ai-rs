use crate::shared::config::loader::AppConfig;

/// Agent 子命令启动入口
///
/// 未来可在此扩展 agent 特有的命令行参数（如 --model、--config 等），
/// 当前直接转发到业务模块。
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    crate::agent::run(cfg)
}
