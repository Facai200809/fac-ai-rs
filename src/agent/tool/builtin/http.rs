//! HTTP 请求工具（http_request）——步骤 8
//!
//! 受限 HTTP 调用：仅允许白名单域名，超时 30 秒，响应体截断到 10KB。
//! POST/PUT/DELETE 有副作用，统一标 `read_only = false`（串行调度）。

use std::time::Duration;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

use serde_json::json;

/// HTTP 请求超时（30 秒）
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// 响应体截断阈值（10KB）
const MAX_BODY_BYTES: usize = 10_240;

/// 受限 HTTP 请求工具
///
/// 仅允许白名单域名的 HTTP 请求。`new()` 创建空白名单（拒绝所有请求），
/// 通过 [`with_allowed_domains`](Self::with_allowed_domains) 配置允许的域名。
pub struct HttpRequestTool {
    /// HTTP 客户端（复用连接池）
    client: reqwest::Client,
    /// 网络出口白名单域名（小写匹配）
    allowed_domains: Vec<String>,
}

impl HttpRequestTool {
    /// 创建空白名单实例（所有请求将被拒绝）
    ///
    /// 步骤 9 集成时通过 `with_allowed_domains` 注入配置。
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self {
            client,
            allowed_domains: Vec::new(),
        }
    }

    /// 创建带白名单的实例
    pub fn with_allowed_domains(domains: Vec<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self {
            client,
            allowed_domains: domains.into_iter().map(|d| d.to_lowercase()).collect(),
        }
    }

    /// 检查 URL 的域名是否在白名单中
    fn is_domain_allowed(&self, url: &str) -> bool {
        let Some(domain) = extract_domain(url) else {
            return false;
        };
        self.allowed_domains
            .iter()
            .any(|allowed| domain == *allowed || domain.ends_with(&format!(".{allowed}")))
    }
}

impl Default for HttpRequestTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl Tool for HttpRequestTool {
    fn name(&self) -> &str {
        "http_request"
    }

    fn description(&self) -> &str {
        "发起 HTTP 请求（GET/POST/PUT/DELETE）。仅限白名单域名。\
         响应体超过 10KB 会自动截断。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "method": {
                    "type": "string",
                    "enum": ["GET", "POST", "PUT", "DELETE"],
                    "description": "HTTP 方法"
                },
                "url": {
                    "type": "string",
                    "description": "请求 URL"
                },
                "headers": {
                    "type": "object",
                    "description": "请求头（可选）"
                },
                "body": {
                    "type": "string",
                    "description": "请求体（可选，POST/PUT 使用）"
                }
            },
            "required": ["method", "url"]
        })
    }

    fn read_only(&self) -> bool {
        false // POST/PUT 有副作用，统一串行
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let method = args["method"].as_str().unwrap_or("GET").to_uppercase();
        let url = match args["url"].as_str() {
            Some(u) => u,
            None => return ToolResult::error(&ctx.session_id, "缺少 url 参数"),
        };

        // 域名白名单校验
        if !self.is_domain_allowed(url) {
            return ToolResult::error(
                &ctx.session_id,
                format!("域名不在白名单：{url}"),
            );
        }

        // 构建请求
        let req_method = match method.as_str() {
            "GET" => reqwest::Method::GET,
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            "DELETE" => reqwest::Method::DELETE,
            other => {
                return ToolResult::error(
                    &ctx.session_id,
                    format!("不支持的 HTTP 方法：{other}"),
                );
            }
        };

        let mut builder = self.client.request(req_method, url);

        // 请求头
        if let Some(headers) = args["headers"].as_object() {
            for (key, val) in headers {
                if let Some(s) = val.as_str() {
                    builder = builder.header(key, s);
                }
            }
        }

        // 请求体
        if let Some(body) = args["body"].as_str() {
            builder = builder.body(body.to_string());
        }

        // 发送请求
        match builder.send().await {
            Ok(resp) => {
                let status = resp.status();
                match resp.text().await {
                    Ok(body) => {
                        let truncated = super::truncate_text(&body, MAX_BODY_BYTES);
                        ToolResult::ok(
                            &ctx.session_id,
                            format!("HTTP {} {}\n\n{}", status.as_u16(), status.canonical_reason().unwrap_or(""), truncated),
                        )
                    }
                    Err(e) => ToolResult::error(
                        &ctx.session_id,
                        format!("读取响应体失败：{e}"),
                    ),
                }
            }
            Err(e) => ToolResult::error(
                &ctx.session_id,
                format!("HTTP 请求失败：{e}"),
            ),
        }
    }
}

// ── 内部工具函数 ──

/// 从 URL 中提取域名（小写）
///
/// 简单解析：`https://api.example.com/path` → `api.example.com`
fn extract_domain(url: &str) -> Option<String> {
    // 去掉协议
    let after_proto = url.split("://").nth(1).unwrap_or(url);
    // 取第一个 `/` 之前的部分
    let host_part = after_proto.split('/').next().unwrap_or(after_proto);
    // 去掉端口号
    let domain = host_part.split(':').next().unwrap_or(host_part);
    if domain.is_empty() {
        None
    } else {
        Some(domain.to_lowercase())
    }
}
