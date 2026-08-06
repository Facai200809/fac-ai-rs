//! 检索工具（web_search / web_fetch）——步骤 8
//!
//! - [`WebSearchTool`]：搜索互联网获取最新信息（需要外部 API key，步骤 9 集成配置）
//! - [`WebFetchTool`]：抓取指定 URL 的网页内容，返回纯文本（去除 HTML 标签）
//!
//! 两者均为只读工具（可并行调度）。

// selfcheck:ignore-unwrap
// 静态正则构造：Regex::new(...).expect("内置正则")——正则均为字面量，
// 编译期错误即编程错误，expect 为安全惯用法（运行期不可能失败）

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

use serde_json::json;

/// 网页抓取超时（30 秒）
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// 响应体截断阈值（10KB）
const MAX_CONTENT_BYTES: usize = 10_240;

// ── HTML 标签清理用的编译期正则 ──

static RE_SCRIPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<script[^>]*>.*?</script>").expect("内置正则"));

static RE_STYLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<style[^>]*>.*?</style>").expect("内置正则"));

static RE_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[^>]+>").expect("内置正则"));

static RE_WHITESPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t]+").expect("内置正则"));

// ════════════════════════════════════════════════════════════════
// WebSearchTool
// ════════════════════════════════════════════════════════════════

/// Web 搜索工具
///
/// 需要外部搜索 API（Tavily / Serper / SerpAPI 等）的 API key。
/// 未配置时返回错误提示。步骤 9 集成时从 AppConfig 注入 API key。
pub struct WebSearchTool {
    /// 搜索 API key（None 表示未配置）
    api_key: Option<String>,
}

impl WebSearchTool {
    /// 创建未配置实例（所有搜索请求返回错误）
    pub fn new() -> Self {
        Self { api_key: None }
    }

    /// 创建带 API key 的实例
    pub fn with_api_key(api_key: String) -> Self {
        Self {
            api_key: Some(api_key),
        }
    }
}

impl Default for WebSearchTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "搜索互联网获取最新信息。返回搜索结果摘要列表。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "搜索关键词"
                },
                "max_results": {
                    "type": "number",
                    "description": "最大返回结果数（默认 5）"
                }
            },
            "required": ["query"]
        })
    }

    fn read_only(&self) -> bool {
        true // 搜索只读，可并行
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let query = match args["query"].as_str() {
            Some(q) => q,
            None => return ToolResult::error(&ctx.session_id, "缺少 query 参数"),
        };

        // 检查 API key
        if self.api_key.is_none() {
            return ToolResult::error(
                &ctx.session_id,
                "搜索服务未配置，请在 AppConfig 中设置 search.api_key",
            );
        }

        // TODO（步骤 9 集成）：根据配置的搜索服务调用实际 API
        // 当前为占位实现，步骤 9 接入 AppConfig 后补全
        ToolResult::error(
            &ctx.session_id,
            format!("搜索功能待集成：query={query}"),
        )
    }
}

// ════════════════════════════════════════════════════════════════
// WebFetchTool
// ════════════════════════════════════════════════════════════════

/// 网页抓取工具
///
/// 抓取指定 URL 的网页内容，返回去除 HTML 标签后的纯文本。
/// 响应体截断到 10KB。
pub struct WebFetchTool {
    /// HTTP 客户端（复用连接池）
    client: reqwest::Client,
}

impl WebFetchTool {
    /// 创建实例
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(FETCH_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self { client }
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
        "抓取指定 URL 的网页内容，返回纯文本（去除 HTML 标签）。\
         内容超过 10KB 会自动截断。"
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

        match self.client.get(url).send().await {
            Ok(resp) => {
                let status = resp.status();
                match resp.text().await {
                    Ok(html) => {
                        let text = strip_html(&html);
                        let truncated = super::truncate_text(&text, MAX_CONTENT_BYTES);
                        ToolResult::ok(
                            &ctx.session_id,
                            format!("HTTP {}\n\n{}", status.as_u16(), truncated),
                        )
                    }
                    Err(e) => ToolResult::error(
                        &ctx.session_id,
                        format!("读取网页内容失败：{e}"),
                    ),
                }
            }
            Err(e) => ToolResult::error(
                &ctx.session_id,
                format!("网页抓取失败：{e}"),
            ),
        }
    }
}

// ── 内部工具函数 ──

/// 去除 HTML 标签，返回纯文本
///
/// 处理流程：移除 script/style 块 → 替换块级标签为换行 → 剥离所有标签 → 压缩空白
fn strip_html(html: &str) -> String {
    // 移除 script 和 style 块
    let without_scripts = RE_SCRIPT.replace_all(html, "");
    let without_styles = RE_STYLE.replace_all(&without_scripts, "");

    // 替换常见块级标签为换行
    let with_newlines = RE_TAG.replace_all(&without_styles, " ");

    // 压缩连续空白
    let compressed = RE_WHITESPACE.replace_all(&with_newlines, " ");

    compressed.trim().to_string()
}
