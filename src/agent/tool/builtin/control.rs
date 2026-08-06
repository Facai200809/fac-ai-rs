//! 控制工具（finish / ask_user）——步骤 8
//!
//! `finish` 和 `ask_user` 是特殊的终止工具：调用后 LoopEngine 应终止循环。
//! 通过覆盖 [`Tool::is_terminal`] 返回 `true` 实现（方案 B，语义清晰，不依赖魔法字符串）。
//!
//! - [`FinishTool`]：agent 完成任务时调用，summary 作为最终输出
//! - [`AskUserTool`]：需要人工补充信息时调用，question 暂停等待用户回答

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

use serde_json::json;

/// 终止循环工具——agent 完成任务时调用
///
/// 调用后 LoopEngine 检测到 `is_terminal() == true`，提取 `summary` 作为最终输出并退出循环。
pub struct FinishTool;

#[async_trait::async_trait]
impl Tool for FinishTool {
    fn name(&self) -> &str {
        "finish"
    }

    fn description(&self) -> &str {
        "任务完成时调用此工具。提供最终输出摘要，调用后 loop 终止。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "summary": {
                    "type": "string",
                    "description": "任务的最终输出摘要"
                }
            },
            "required": ["summary"]
        })
    }

    fn read_only(&self) -> bool {
        false
    }

    fn is_terminal(&self) -> bool {
        true // 终止工具：调用后 LoopEngine 退出循环
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let summary = args["summary"].as_str().unwrap_or("");
        ToolResult::ok(&ctx.session_id, summary)
    }
}

/// 请求用户输入工具——需要人工补充信息时调用
///
/// 演进重构步骤 4：`ask_user` 从终止工具改为**挂起工具**（`is_terminal() == false`），
/// 调用后返回 [`ToolResult::suspend`]——run 进入 `Waiting`，等待用户决策
/// （`mas agent resume` 恢复）。对应 `agent-contract.md` §3 挂起信号。
pub struct AskUserTool;

#[async_trait::async_trait]
impl Tool for AskUserTool {
    fn name(&self) -> &str {
        "ask_user"
    }

    fn description(&self) -> &str {
        "当缺少必要信息时，向用户提问。调用后 loop 挂起等待用户回答。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "question": {
                    "type": "string",
                    "description": "向用户提出的问题"
                }
            },
            "required": ["question"]
        })
    }

    fn read_only(&self) -> bool {
        false
    }

    fn is_terminal(&self) -> bool {
        false // 挂起工具（非终止）：调用后 run 进入 Waiting，而非 Completed
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let question = match args["question"].as_str() {
            Some(q) => q,
            None => return ToolResult::error(&ctx.session_id, "缺少 question 参数"),
        };
        ToolResult::suspend(&ctx.session_id, question)
    }
}
