//! Agent 核心运行时
//!
//! 当前阶段：LLM Provider trait 抽象 + genai 封装（步骤 5）
//! 已实现：
//! - Tool trait + ToolRegistry（步骤 1+2）
//! - Hook 引擎（步骤 3）
//! - Session 管理（步骤 4）
//! - LLM Provider 适配层（步骤 5）
//! 未来将包含：
//! - master loop 状态机（reason → tool → feedback）
//! - 脚本运行时 + 基础工具集

/// 工具子系统（步骤 1+2）：Tool trait + ToolContext + ToolSpec + ToolRegistry
pub mod tool;
/// Hook 引擎（步骤 3）：PreToolUse / PostToolUse 拦截点
pub mod hook;
/// Session 管理（步骤 4）：会话状态 + 预算追踪 + 上下文管理
pub mod session;
/// Agent 持久化入口（步骤 4）：ConversationContext
pub mod store;

/// LLM Provider 适配层（步骤 5）：LlmProvider trait + genai 封装
pub mod provider;

use crate::shared::config::loader::AppConfig;

/// Agent 子命令入口
///
/// `demo` 参数决定运行哪个验证场景：
/// - `chat`（默认）：流式对话，验证连通性
/// - `tool`：tool calling 完整闭环
/// - `structured`：JSON Schema vs Example 对比
pub async fn run(cfg: &AppConfig, demo: Option<String>) -> anyhow::Result<()> {
    let demo = demo.as_deref().unwrap_or("chat");
    provider::run_demo(&cfg.agent.llm, demo).await
}
