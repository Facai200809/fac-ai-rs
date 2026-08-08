//! MCP 工具适配器——实现 Tool trait，转发到远端 server。
//!
//! call() 需活体远端 MCP server，无法纯单测（测试策略：集成测试 / test/tmp/）。
//! selfcheck:ignore-coverage
//!
//! 将 rmcp 拉取到的远端工具适配为本地 [`Tool`] trait 实现，
//! 让 LoopEngine 的调度、hook 审计、超时防线零改造覆盖 MCP 工具。
//! 一工具一实例，同一 server 的多工具共享同一 [`McpConnection`]。

use std::sync::Arc;
use std::time::Duration;

use crate::agent::external::mcp::client::{McpConnection, RemoteTool};
use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

/// 远端工具适配器（一工具一实例，共享同一连接）
pub struct McpTool {
    /// 远端工具名
    name: String,
    /// 远端工具描述
    description: String,
    /// 参数 JSON Schema（tools/list 直通）
    schema: serde_json::Value,
    /// 共享连接（Arc：同一 server 的多工具共用会话）
    connection: Arc<McpConnection>,
    /// 工具调用超时（复用 tool-timeout-secs）
    timeout: Duration,
}

impl McpTool {
    /// 由 tools/list 项 + 共享连接 + 超时构造
    ///
    /// `timeout` 取自 `config.agent.tool_timeout_secs`，由装配层（步骤 5）注入。
    pub fn new(remote: &RemoteTool, connection: Arc<McpConnection>, timeout: Duration) -> Self {
        Self {
            name: remote.name.clone(),
            description: remote.description.clone(),
            schema: remote.schema.clone(),
            connection,
            timeout,
        }
    }
}

#[async_trait::async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn schema(&self) -> serde_json::Value {
        self.schema.clone()
    }

    // read_only 不覆盖：默认 false（MCP 无只读声明，保守串行，对齐设计文档 §4.3）

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        // 转发 tools/call（受 timeout 约束，超时由 client 层处理）
        match self
            .connection
            .call_tool(&self.name, args, self.timeout)
            .await
        {
            // 成功
            Ok((text, false)) => ToolResult::ok(&ctx.session_id, text),

            // 远端协议 is_error（工具级错误，不中断 loop，模型自我修正）
            Ok((text, true)) => ToolResult::error(&ctx.session_id, text),

            // 网络/超时错误（含可读原因，模型可自我修正）
            Err(e) => ToolResult::error(&ctx.session_id, e.to_string()),
        }
    }
}
