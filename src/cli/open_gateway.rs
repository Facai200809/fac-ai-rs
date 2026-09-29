// selfcheck:ignore-coverage
// 纯 clap 转发层，无可测业务逻辑（与 cli/gateway.rs 同构）

use crate::shared::config::loader::AppConfig;

/// 开放网关子命令启动入口（公网面，ADR-057）。
///
/// 配置裁剪校验（不持 jwt-secret）已在 `main.rs` 按角色完成，此处直接转发。
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    crate::gateway::run_open(cfg)
}
