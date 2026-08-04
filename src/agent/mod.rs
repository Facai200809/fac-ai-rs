//! Agent 核心运行时
//!
//! 当前阶段：LLM Provider 验证 demo（基于 genai）
//! 未来这里会包含：
//! - master loop 状态机（reason → tool → feedback）
//! - Tool trait + ToolRegistry
//! - Session 管理

/// 工具子系统（步骤 1+2）：Tool trait + ToolContext + ToolSpec + ToolRegistry
pub mod tool;
/// Hook 引擎（步骤 3）：PreToolUse / PostToolUse 拦截点
pub mod hook;
/// Session 管理（步骤 4）：会话状态 + 预算追踪 + 上下文管理
pub mod session;
/// Agent 持久化入口（步骤 4）：ConversationContext
pub mod store;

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
