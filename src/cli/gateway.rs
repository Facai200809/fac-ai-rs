// selfcheck:ignore-coverage
// 纯 clap 转发层，无可测业务逻辑（与 cli/agent.rs 一致）

use crate::shared::config::loader::AppConfig;

/// Gateway 子命令启动入口
///
/// 未来可在此扩展 gateway 特有的命令行参数（如 --port、--cors 等），
/// 当前直接转发到业务模块。
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    crate::gateway::run(cfg)
}
