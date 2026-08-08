//! Streamable HTTP 客户端封装——握手 + 认证 + 工具拉取。
//!
//! 所有函数需活体 MCP server 端点，无法纯单测（测试策略：集成测试 / test/tmp/）。
//! selfcheck:ignore-coverage
//!
//! 基于 rmcp（官方 MCP Rust SDK）的 Streamable HTTP 传输能力，
//! 屏蔽 JSON-RPC 协议细节，向装配层（步骤 5 load_and_register）提供最小接口。
//!
//! 一期不跨会话复用连接：每个 run 首 turn 独立握手，保持无状态隔离
//!（ADR-009 设计文档 §5）。

use std::time::Duration;

use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt};

// ── 对外类型 ──────────────────────────────────────────────────

/// 单个远程工具的描述（tools/list 返回项的结构化子集）
pub struct RemoteTool {
    /// 工具名（MCP server 命名空间内唯一）
    pub name: String,
    /// 工具描述（可能为空）
    pub description: String,
    /// 参数 JSON Schema
    pub schema: serde_json::Value,
}

/// 已建立的 MCP server 连接（多工具共享；Arc 由装配层持有）
///
/// 生命周期 = 单次 run；drop 时 rmcp 自动断开 transport。
pub struct McpConnection {
    /// server 名（诊断日志用）
    pub server_name: String,
    /// 底层 rmcp client service
    inner: RunningService<RoleClient, ()>,
}

// ── 连接 + 工具拉取 ──────────────────────────────────────────

/// 与远端 MCP server 握手并拉取工具清单
///
/// # 参数
/// - `server_name`：server 名（诊断日志 / 错误信息引用）
/// - `endpoint`：Streamable HTTP URL（如 `https://example.com/mcp`）
/// - `auth_header`：Bearer token 值（None = 不注入认证；rmcp 自动添加 `Bearer ` 前缀）
/// - `timeout`：整体超时（复用 `tool-timeout-secs`）
///
/// # 返回
/// 成功返回 `(McpConnection, Vec<RemoteTool>)`；失败返回 Err（含 endpoint + 可读原因，不含密钥）。
///
/// # 设计要点
/// - 握手（initialize + initialized）和 tools/list 均受 timeout 约束
/// - 认证 header 只在此处构造 transport 时注入一次（coding-rule §3）
/// - 错误信息不含 auth_header 明文
pub async fn connect_and_list_tools(
    server_name: &str,
    endpoint: &str,
    auth_header: Option<&str>,
    timeout: Duration,
) -> anyhow::Result<(McpConnection, Vec<RemoteTool>)> {
    // 1. 构造 transport config（auth_header 在此注入一次）
    let mut config = StreamableHttpClientTransportConfig::with_uri(endpoint);
    if let Some(token) = auth_header {
        config = config.auth_header(token);
    }
    let transport = StreamableHttpClientTransport::from_config(config);

    // 2. 握手（initialize + notifications/initialized）
    tracing::debug!(server = server_name, endpoint, "MCP 握手开始");
    let service = tokio::time::timeout(timeout, ().serve(transport))
        .await
        .map_err(|_| {
            anyhow::anyhow!("MCP server 握手超时（server={server_name}, endpoint={endpoint}）")
        })?
        .map_err(|e| {
            anyhow::anyhow!("MCP server 握手失败（server={server_name}, endpoint={endpoint}）：{e}")
        })?;

    // 3. 拉取工具清单（list_all_tools 自动分页聚合）
    tracing::debug!(server = server_name, endpoint, "MCP 工具拉取开始");
    let tools = tokio::time::timeout(timeout, service.peer().list_all_tools())
        .await
        .map_err(|_| {
            anyhow::anyhow!("MCP server 工具拉取超时（server={server_name}, endpoint={endpoint}）")
        })?
        .map_err(|e| {
            anyhow::anyhow!(
                "MCP server 工具拉取失败（server={server_name}, endpoint={endpoint}）：{e}"
            )
        })?;

    let tool_count = tools.len();
    let remote_tools: Vec<RemoteTool> = tools
        .into_iter()
        .map(|t| RemoteTool {
            name: t.name.to_string(),
            description: t
                .description
                .as_ref()
                .map(|d| d.to_string())
                .unwrap_or_default(),
            schema: t.schema_as_json_value(),
        })
        .collect();

    tracing::info!(
        server = server_name,
        endpoint,
        tool_count,
        "MCP server 连接成功，已拉取工具清单"
    );

    Ok((
        McpConnection {
            server_name: server_name.to_string(),
            inner: service,
        },
        remote_tools,
    ))
}

// ── 工具调用 ──────────────────────────────────────────────────

impl McpConnection {
    /// 调用远端工具
    ///
    /// # 参数
    /// - `tool_name`：工具名（tools/list 返回的 name）
    /// - `args`：工具参数（JSON Value；Object → 作为 arguments 传入，其他类型忽略）
    /// - `timeout`：调用超时（复用 `tool-timeout-secs`）
    ///
    /// # 返回
    /// `(text, is_error)` —— text 为所有 TextContent 的聚合文本；is_error 标识工具级错误。
    pub async fn call_tool(
        &self,
        tool_name: &str,
        args: serde_json::Value,
        timeout: Duration,
    ) -> anyhow::Result<(String, bool)> {
        // 构造调用参数
        let mut params = CallToolRequestParams::new(tool_name.to_string());
        if let serde_json::Value::Object(map) = args {
            params = params.with_arguments(map);
        }

        tracing::debug!(
            server = %self.server_name,
            tool = tool_name,
            "MCP 工具调用开始"
        );

        let result: CallToolResult = tokio::time::timeout(timeout, self.inner.call_tool(params))
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "MCP 工具调用超时（server={}, tool={tool_name}）",
                    self.server_name
                )
            })?
            .map_err(|e| {
                anyhow::anyhow!(
                    "MCP 工具调用失败（server={}, tool={tool_name}）：{e}",
                    self.server_name
                )
            })?;

        // 聚合文本输出（Image / Audio / Resource 等非文本块跳过）
        let text: String = result
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text(tc) => Some(tc.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");

        let is_error = result.is_error.unwrap_or(false);

        if is_error {
            tracing::warn!(
                server = %self.server_name,
                tool = tool_name,
                "MCP 工具返回错误：{text}"
            );
        }

        Ok((text, is_error))
    }
}
