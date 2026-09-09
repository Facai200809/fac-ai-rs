//! MCP 统一连接入口——按 transport 强制分派（Auto 探测）+ 工具拉取健壮性。
//!
//! 所有函数需活体 MCP server 端点，无法纯单测（测试策略：集成测试 / test/tmp/）。
//! selfcheck:ignore-coverage
//!
//! 多传输（Streamable HTTP + legacy SSE，ADR-041）：`connect_and_list_tools` 作为
//! 唯一统一入口，按存储值三态 `transport` 分派（`Sse`/`StreamableHttp` 强制不探测，
//! `Auto` 运行时探测），握手与工具拉取的错误统一归为 `McpConnectError`（含 is_retryable / hint）。
//! 供 agent 运行时、gateway 管理面、cli 管理路径共同调用，保证「单一连接入口」layer 无关。
//!
//! 一期不跨会话复用连接：每个 run 首 turn 独立握手，保持无状态隔离（ADR-009 设计文档 §5）。

use std::time::Duration;

use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock};
use rmcp::service::RunningService;
use rmcp::RoleClient;

use crate::shared::mcp::transport::probe::{
    classify_display_err, probe_transport, McpConnectError, TransportKind,
};
use crate::shared::schema::mcp::McpTransport;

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

/// 与远端 MCP server 握手并拉取工具清单（按 transport 三态分派；Auto 探测）
///
/// # 参数
/// - `server_name`：server 名（诊断日志 / 错误信息引用）
/// - `endpoint`：MCP 端点 URL
/// - `transport`：传输形式（`Auto` 运行时探测；`StreamableHttp`/`Sse` 强制不探测）
/// - `auth_header`：Bearer token 值（None = 不注入认证；rmcp 自动添加 `Bearer ` 前缀）
/// - `timeout`：整体超时（复用 `tool-timeout-secs`）
///
/// # 返回
/// 成功返回 `(McpConnection, Vec<RemoteTool>)`；失败返回 `McpConnectError`
/// （含 is_retryable / hint，且错误信息不含密钥）。
pub async fn connect_and_list_tools(
    server_name: &str,
    endpoint: &str,
    transport: McpTransport,
    auth_header: Option<&str>,
    timeout: Duration,
) -> Result<(McpConnection, Vec<RemoteTool>), McpConnectError> {
    // 1. 解析传输形态：强制态直接用存储值；Auto 态探测
    let kind = match transport {
        McpTransport::Sse => TransportKind::Sse,
        McpTransport::StreamableHttp => TransportKind::StreamableHttp,
        McpTransport::Auto => probe_transport(endpoint, timeout).await?,
    };

    // 2. 握手（按 kind 分派）
    let service = match kind {
        TransportKind::Sse => {
            tracing::info!(server = server_name, endpoint, "transport=sse，走 legacy SSE");
            crate::shared::mcp::transport::sse::serve_service(endpoint, auth_header, timeout).await?
        }
        TransportKind::StreamableHttp => {
            tracing::debug!(server = server_name, endpoint, "transport=streamable_http");
            crate::shared::mcp::transport::streamable_http::serve_service(endpoint, auth_header, timeout).await?
        }
    };

    // 3. 拉取工具清单（独立超时 + 瞬时错误限次重试，针对同一 service，不重握手）
    let tools = list_tools(server_name, endpoint, &service, timeout).await?;

    let tool_count = tools.len();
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
        tools,
    ))
}

/// 工具拉取健壮性：分类 + 瞬时限次重试（针对同一 RunningService，tools/list 幂等，不重握手）
///
/// `list_all_tools` 自动分页聚合；瞬时错误（is_retryable）最多重试 2 次、指数退避 + jitter；
/// 确定性错误立即失败。
async fn list_tools(
    server_name: &str,
    endpoint: &str,
    service: &RunningService<RoleClient, ()>,
    timeout: Duration,
) -> Result<Vec<RemoteTool>, McpConnectError> {
    const MAX_RETRIES: u32 = 2;
    let mut attempt = 0u32;

    loop {
        match tokio::time::timeout(timeout, service.peer().list_all_tools()).await {
            Ok(Ok(tools)) => {
                let remote_tools = tools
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
                return Ok(remote_tools);
            }
            Ok(Err(e)) => {
                let mcp_err = classify_display_err(&e, endpoint);
                tracing::warn!(
                    server = server_name,
                    endpoint,
                    error = %e,
                    "MCP 工具拉取失败"
                );
                if mcp_err.is_retryable() && attempt < MAX_RETRIES {
                    attempt += 1;
                    let backoff = 200u64 << attempt;
                    tokio::time::sleep(Duration::from_millis(backoff)).await;
                    continue;
                }
                return Err(mcp_err);
            }
            Err(_) => {
                if attempt < MAX_RETRIES {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(200u64 << attempt)).await;
                    continue;
                }
                return Err(McpConnectError::Timeout(format!(
                    "工具拉取超时（server={server_name}, endpoint=`{endpoint}`）"
                )));
            }
        }
    }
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