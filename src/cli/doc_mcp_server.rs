// selfcheck:ignore-coverage
// 纯 clap 转发层，无可测业务逻辑（与 cli/gateway.rs 一致）

use crate::shared::config::loader::AppConfig;

/// doc-mcp-server 子命令入口：转发到 mcp_server 应用层模块（ADR-029）
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    crate::mcp_server::run(cfg)
}
