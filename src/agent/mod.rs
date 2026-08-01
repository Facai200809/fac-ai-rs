//! Agent 核心运行时占位
//!
//! 未来这里会包含：
//! - master loop 状态机（reason → tool → feedback）
//! - Tool trait + ToolRegistry
//! - LLM Provider 适配层
//! - Session 管理

use crate::shared::config::loader::AppConfig;

pub fn run(_cfg: &AppConfig) -> anyhow::Result<()> {
    tracing::info!("Agent CLI 启动（待实现）");
    println!("MAS Agent CLI - 待实现");
    println!("未来这里将启动 master loop 交互式对话");
    Ok(())
}
