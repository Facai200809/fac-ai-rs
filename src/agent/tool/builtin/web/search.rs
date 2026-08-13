//! web_search 工具：调用自托管 SearXNG 元搜索引擎 JSON API

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

use super::{fetch_html, new_client};

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::json;

/// 默认返回条数
const DEFAULT_RESULT_LIMIT: usize = 10;

/// 单次返回条数上限（防上下文膨胀）
const MAX_RESULT_LIMIT: usize = 20;

/// 网页搜索工具
///
/// 调用自托管 SearXNG 实例的 JSON API 执行元搜索（聚合多引擎去重），
/// 返回结果列表（标题 + URL + 摘要）。未配置 SearXNG 实例时调用返回降级错误提示。
pub struct WebSearchTool {
    /// HTTP 客户端（复用连接池，带浏览器 UA）
    client: reqwest::Client,
    /// SearXNG 实例地址（None 表示未配置，调用时降级报错）
    searxng_url: Option<String>,
}

impl WebSearchTool {
    /// 创建实例（searxng_url 为 None 时调用返回降级提示）
    pub fn new(searxng_url: Option<String>) -> Self {
        Self {
            client: new_client(),
            searxng_url,
        }
    }
}

impl Default for WebSearchTool {
    fn default() -> Self {
        Self::new(None)
    }
}

#[async_trait::async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "联网搜索关键词（调用自托管 SearXNG 元搜索引擎，聚合多引擎去重），返回结果列表（标题 + URL + 摘要）。\
         用于从问题出发发现候选网页，再配合 web_fetch 抓取正文。\
         关键词建议更精确（如「崩坏星穹铁道 姬子启行 攻略」），避免歧义；\
         搜最新资讯时用 time 参数限定时间范围（day/week/month/year）。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "q": {
                    "type": "string",
                    "description": "搜索关键词（建议精确，含作品名/站点名）"
                },
                "num": {
                    "type": "integer",
                    "description": "返回条数（默认 10，上限 20）"
                },
                "time": {
                    "type": "string",
                    "enum": ["day", "week", "month", "year"],
                    "description": "时间范围过滤（可选）：day/week/month/year，搜最新资讯时建议 day 或 week"
                }
            },
            "required": ["q"]
        })
    }

    fn read_only(&self) -> bool {
        true // 搜索只读，可并行
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let Some(q) = args["q"].as_str() else {
            return ToolResult::error(&ctx.session_id, "缺少 q 参数");
        };

        let limit = match args["num"].as_u64() {
            Some(n) => (n as usize).clamp(1, MAX_RESULT_LIMIT),
            None => DEFAULT_RESULT_LIMIT,
        };

        let Some(base) = self.searxng_url.as_deref() else {
            return ToolResult::error(
                &ctx.session_id,
                "未配置 SearXNG 实例（agent.searxng-url），无法搜索",
            );
        };

        let encoded = utf8_percent_encode(q, NON_ALPHANUMERIC);
        let mut url = format!(
            "{}/search?q={}&format=json",
            base.trim_end_matches('/'),
            encoded
        );
        if let Some(time) = args["time"].as_str() {
            url.push_str(&format!("&time_range={time}"));
        }

        let (status, _content_type, body) =
            match fetch_html(&self.client, &url, &ctx.session_id).await {
                Ok(x) => x,
                Err(e) => return e,
            };

        match format_search_results(&body, limit) {
            Ok(md) => ToolResult::ok(&ctx.session_id, format!("HTTP {status}\n\n{md}")),
            Err(e) => ToolResult::error(&ctx.session_id, e),
        }
    }
}

/// 纯函数：解析 SearXNG JSON 响应，格式化为 Markdown 结果列表
///
/// - `body`：SearXNG 返回的 JSON 文本
/// - `limit`：最多返回条数
/// 成功返回 Markdown；解析失败 / 无 results 返回 Err(描述)
pub(crate) fn format_search_results(body: &str, limit: usize) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("搜索响应解析失败：{e}"))?;

    let results = value
        .get("results")
        .and_then(|r| r.as_array())
        .ok_or_else(|| "搜索响应缺少 results 字段".to_string())?;

    if results.is_empty() {
        return Ok("（无搜索结果）".to_string());
    }

    let mut lines = Vec::new();
    for (i, item) in results.iter().take(limit).enumerate() {
        let title = item.get("title").and_then(|t| t.as_str()).unwrap_or("");
        let url = item.get("url").and_then(|u| u.as_str()).unwrap_or("");
        let content = item.get("content").and_then(|c| c.as_str()).unwrap_or("");

        // 标题为空时回退用 url，避免生成空的链接文本
        let title_display = if title.is_empty() { url } else { title };
        if url.is_empty() {
            lines.push(format!("{}. {}", i + 1, title_display));
        } else {
            lines.push(format!("{}. [{}]({})", i + 1, title_display, url));
        }
        if !content.is_empty() {
            lines.push(format!("   {content}"));
        }
    }

    Ok(lines.join("\n"))
}
