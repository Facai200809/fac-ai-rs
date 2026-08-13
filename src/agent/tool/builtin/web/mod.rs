//! Web 工具模块（web_structure + web_fetch + web_search）
//!
//! 归并 web 相关的抓取与解析工具，共享 fetch 脚手架、忽略标签。
//! - `structure`：`web_structure` 结构提取（看结构写爬虫）
//! - `markdown`：`html_to_markdown` 格式压缩（读正文）
//! - `fetch`：`web_fetch` 抓取工具（读正文）
//! - `search`：`web_search` 元搜索工具（找 URL）

use std::time::Duration;

use crate::shared::schema::chat::ToolResult;

/// 网页抓取超时（30 秒）
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// 浏览器 User-Agent（缓解反爬，避免被识别为默认 reqwest UA）
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36";

/// 原始响应体上限（5MB，超限直接报错，不解析）
const FETCH_MAX_BYTES: usize = 5 * 1024 * 1024;

/// 忽略标签：不进入结构树 / Markdown 输出（structure 与 markdown 共用）
const SKIP_TAGS: &[&str] = &[
    "script", "style", "meta", "link", "noscript",
    "svg", "iframe", "video", "canvas", "template",
];

pub(crate) mod fetch;
pub(crate) mod markdown;
pub(crate) mod search;
pub(crate) mod structure;

pub use fetch::WebFetchTool;
pub use search::WebSearchTool;
pub use structure::WebStructureTool;

/// 构造带 30s 超时 + 浏览器 UA 的 HTTP 客户端（连接池复用）
fn new_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .user_agent(BROWSER_UA)
        .build()
        .unwrap_or_default()
}

/// 抓取 URL，返回 `(HTTP 状态码, Content-Type, 原始响应体)`；含协议校验与 5MB 上限
///
/// 被 [`structure::WebStructureTool`] 与 [`fetch::WebFetchTool`] 复用。
async fn fetch_html(
    client: &reqwest::Client,
    url: &str,
    session_id: &str,
) -> Result<(u16, Option<String>, String), ToolResult> {
    // 协议校验：仅 http/https
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(ToolResult::error(
            session_id,
            format!("仅支持 http/https 协议：{url}"),
        ));
    }

    match client.get(url).send().await {
        Ok(resp) => {
            let status = resp.status();
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            match resp.text().await {
                Ok(html) => {
                    if html.len() > FETCH_MAX_BYTES {
                        return Err(ToolResult::error(
                            session_id,
                            format!("响应体积超限（> {} 字节），拒绝解析", FETCH_MAX_BYTES),
                        ));
                    }
                    Ok((status.as_u16(), content_type, html))
                }
                Err(e) => Err(ToolResult::error(
                    session_id,
                    format!("读取响应体失败：{e}"),
                )),
            }
        }
        Err(e) => Err(ToolResult::error(
            session_id,
            format!("网页抓取失败：{e}"),
        )),
    }
}
