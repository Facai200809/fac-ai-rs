//! Streamable HTTP 连接封装（initialize + tools/list + tools/call，错误→`McpConnectError`）。
//!
//! 这是「仅 Streamable HTTP」能力的抽取层：把 rmcp 的 Streamable HTTP 握手包一层，
//! 错误统一映射到 `McpConnectError`，供统一连接入口 `client::connect_and_list_tools` 分派调用。

use std::time::Duration;

use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt};

use crate::shared::mcp::transport::probe::{classify_display_err, McpConnectError};

/// 构造 rmcp Streamable HTTP transport 并握手，返回 RunningService
///
/// - `auth_header`：Bearer token 值（None = 不注入；rmcp 自动添加 `Bearer ` 前缀）
/// - `timeout`：握手（initialize + initialized）总超时
/// - 错误按 `classify_display_err` 归为 `McpConnectError`（含 is_retryable / hint）
pub async fn serve_service(
    endpoint: &str,
    auth_header: Option<&str>,
    timeout: Duration,
) -> Result<RunningService<RoleClient, ()>, McpConnectError> {
    let mut config = StreamableHttpClientTransportConfig::with_uri(endpoint);
    if let Some(token) = auth_header {
        config = config.auth_header(token);
    }
    let transport = StreamableHttpClientTransport::from_config(config);

    tokio::time::timeout(timeout, ().serve(transport))
        .await
        .map_err(|_| McpConnectError::Timeout(format!("握手超时（endpoint=`{endpoint}`）")))?
        .map_err(|e| classify_display_err(&e, endpoint))
}