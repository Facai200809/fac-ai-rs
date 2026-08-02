//! Agent 核心运行时
//!
//! 当前阶段：LLM Provider 验证 demo（基于 genai）
//! 未来这里会包含：
//! - master loop 状态机（reason → tool → feedback）
//! - Tool trait + ToolRegistry
//! - Session 管理

/// 核心数据结构（步骤 1）：Tool trait 及消息类型，loop 各模块的通用语言
pub mod message;
/// 核心数据结构（步骤 1）：Tool trait 及其周边类型
pub mod tool;
/// 工具注册中心（步骤 2）：ToolRegistry + ToolSpec
pub mod registry;
/// Hook 引擎（步骤 3）：PreToolUse / PostToolUse 拦截点
pub mod hook;

pub mod provider;

use crate::shared::config::loader::AppConfig;

/// Agent 子命令入口
///
/// `demo` 参数决定运行哪个验证场景：
/// - `chat`（默认）：流式对话，验证连通性
/// - `tool`：tool calling 完整闭环
/// - `structured`：JSON Schema vs Example 对比
pub async fn run(cfg: &AppConfig, demo: Option<String>) -> anyhow::Result<()> {
    let client = provider::build_client(&cfg.agent.llm)?;
    let model = &cfg.agent.llm.model;

    match demo.as_deref() {
        Some("tool") => provider::run_tool_demo(&client, model).await?,
        Some("structured") => provider::run_structured_demo(&client, model).await?,
        _ => provider::run_chat_demo(&client, model).await?,
    }

    Ok(())
}
