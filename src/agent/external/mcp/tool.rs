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

use crate::agent::tool::{Tool, ToolContext, COMMENT_FIELD};
use crate::shared::mcp::client::{McpConnection, RemoteTool};
use crate::shared::schema::chat::ToolResult;

/// MCP 工具命名空间前缀（plan 01 §2.3：`mcp__serverName__toolName`）
const MCP_PREFIX: &str = "mcp__";

/// 构造带命名空间的注册名：`mcp__{server_name}__{remote_name}`
///
/// 避免 MCP 工具与内置工具重名（如两个 `search`），
/// 同时让 LLM 和用户一眼区分工具来源。
///
/// 注册名需作为 function name 下发给 LLM（OpenAI/DeepSeek 规定 `^[a-zA-Z0-9_-]+$`），
/// 故 `server_name` / `remote_name` 中不合规字符（如点号 `data.action`）会在各自段内
/// 原地替换为 `__`（如 `mcp__cy__data__action`）。远端原始名仍保留在
/// [`McpTool::remote_name`]，`tools/call` 转发不受影响。
pub fn mcp_tool_name(server_name: &str, remote_name: &str) -> String {
    format!(
        "{MCP_PREFIX}{}__{}",
        sanitize_segment(server_name),
        sanitize_segment(remote_name)
    )
}

/// 将单段工具名中不合规字符（非 `a-zA-Z0-9_-`）整体替换为 `__`。
fn sanitize_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for c in segment.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            out.push(c);
        } else {
            out.push_str("__");
        }
    }
    out
}

/// 远端工具适配器（一工具一实例，共享同一连接）
pub struct McpTool {
    /// 注册名（带前缀：`mcp__{server}__{remote}`）——供 ToolRegistry 查找 + LLM 识别
    registry_name: String,
    /// 远端工具名（tools/list 原始名）——转发 tools/call 时使用
    remote_name: String,
    /// 远端工具描述（前置 server 来源信息）
    description: String,
    /// 参数 JSON Schema（tools/list 直通）
    schema: serde_json::Value,
    /// 远端是否声明同名 `comment` 参数——true 则透传平台注入的 comment 字段，false 则剥离（ADR-045）
    ///
    /// 构造期据 tools/list schema 判定：`comment` 属性**存在**即为真参数（不限类型），
    /// 与 `tool_specs()`（registry）注入平台 comment 的平台字段天然区分。
    forward_comment: bool,
    /// 共享连接（Arc：同一 server 的多工具共用会话）
    connection: Arc<McpConnection>,
    /// 工具调用超时（复用 tool-timeout-secs）
    timeout: Duration,
}

impl McpTool {
    /// 由 tools/list 项 + 共享连接 + server 名 + 超时构造
    ///
    /// `server_name`：MCP server 名（来自 agent_mcp_servers.name），用于命名空间前缀
    /// `timeout` 取自 `config.agent.tool_timeout_secs`，由装配层（步骤 5）注入。
    pub fn new(
        server_name: &str,
        remote: &RemoteTool,
        connection: Arc<McpConnection>,
        timeout: Duration,
    ) -> Self {
        Self {
            registry_name: mcp_tool_name(server_name, &remote.name),
            remote_name: remote.name.clone(),
            description: format!(
                "[MCP: {server_name}] {}",
                if remote.description.is_empty() {
                    &remote.name
                } else {
                    &remote.description
                }
            ),
            schema: remote.schema.clone(),
            forward_comment: remote_declares_comment(&remote.schema),
            connection,
            timeout,
        }
    }
}

/// 远端 schema 是否声明同名 `comment` 属性——**存在**即为真参数（不限类型），决定 `call` 是否透传。
///
/// 与 `tool_specs()`（registry）注入的平台 comment 字段天然区分（ADR-045）。
pub(crate) fn remote_declares_comment(schema: &serde_json::Value) -> bool {
    schema
        .get("properties")
        .and_then(|p| p.get(COMMENT_FIELD))
        .is_some()
}

/// 转发远端前对参数预处理：平台注入的 comment 默认剥离（不透传），远端声明同名 comment 时原样透传。
///
/// 仅剥离 object 的 `comment`；非 object 参数（空 `{}` / 数组等）原样放行。
pub(crate) fn strip_comment(args: serde_json::Value, forward_comment: bool) -> serde_json::Value {
    if forward_comment {
        return args; // 远端声明了 comment（真参数），原样透传
    }
    match args {
        serde_json::Value::Object(mut map) => {
            map.remove(COMMENT_FIELD);
            serde_json::Value::Object(map)
        }
        other => other,
    }
}

#[async_trait::async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.registry_name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn schema(&self) -> serde_json::Value {
        self.schema.clone()
    }

    // read_only 不覆盖：默认 false（MCP 无只读声明，保守串行，对齐设计文档 §4.3）

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        // 远端未声明 comment 时剥离平台注入的 comment（不透传）；远端声明同名 comment 时原样透传（ADR-045）
        let forwarded = strip_comment(args, self.forward_comment);
        // 转发 tools/call——用远端原始名（远端 server 不认识前缀）
        match self
            .connection
            .call_tool(&self.remote_name, forwarded, self.timeout)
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
