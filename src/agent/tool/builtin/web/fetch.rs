//! web_fetch 工具：抓取 URL，HTML → Markdown 压缩后返回（不裁剪、不折叠）

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

use super::{fetch_html, markdown::html_to_markdown, new_client};

use serde_json::json;

/// Markdown 输出上限（200KB，超限返回引导提示）
const FETCH_MARKDOWN_MAX_BYTES: usize = 200 * 1024;

/// 超限引导提示（一行，引导 LLM 走 web_structure + run_script_by_deno 提取）
const OVERSIZE_HINT: &str =
    "目标过大超限，请根据 web_structure 信息编写爬虫提取数据到 json 后再按需使用！";

/// 网页抓取工具
///
/// 抓取指定 URL 的网页内容，HTML 转换为 Markdown 返回（保留结构、不裁剪正文）。
pub struct WebFetchTool {
    /// HTTP 客户端（复用连接池）
    client: reqwest::Client,
}

impl WebFetchTool {
    /// 创建实例
    pub fn new() -> Self {
        Self {
            client: new_client(),
        }
    }
}

impl Default for WebFetchTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl Tool for WebFetchTool {
    fn name(&self) -> &str {
        "web_fetch"
    }

    fn description(&self) -> &str {
        "抓取指定 URL 的网页内容，HTML 转换为 Markdown 返回（保留结构、不裁剪正文）。\
         对 JS 渲染的 SPA 页面可能返回空内容，此时改用 web_structure 查看结构、或 run_script_by_deno 调站点 API。\
         输出超过 200KB 时返回引导提示，建议改用 web_structure 编写爬虫提取数据。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "要抓取的网页 URL"
                }
            },
            "required": ["url"]
        })
    }

    fn read_only(&self) -> bool {
        true // 抓取只读，可并行
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let url = match args["url"].as_str() {
            Some(u) => u,
            None => return ToolResult::error(&ctx.session_id, "缺少 url 参数"),
        };

        let (status, content_type, html) = match fetch_html(&self.client, url, &ctx.session_id).await
        {
            Ok(x) => x,
            Err(e) => return e,
        };

        // 内容类型判断：text/html → Markdown；否则原样返回（Content-Type 缺失默认按 HTML）
        let is_html = content_type.as_deref().map_or(true, |ct| {
            ct.contains("html") || ct.contains("xhtml")
        });
        let content = if is_html {
            html_to_markdown(&html)
        } else {
            html
        };

        if content.len() > FETCH_MARKDOWN_MAX_BYTES {
            return ToolResult::ok(&ctx.session_id, OVERSIZE_HINT);
        }

        ToolResult::ok(
            &ctx.session_id,
            format!("HTTP {status}\n\n{content}"),
        )
    }
}
