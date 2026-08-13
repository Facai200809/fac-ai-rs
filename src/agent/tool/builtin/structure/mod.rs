//! 结构提取工具（web_structure）——ADR-019
//!
//! 抓取指定 URL 并返回其 DOM 结构摘要（Markdown），供 LLM 据结构编写爬虫代码。
//! 返回「结构」而非「正文」：只含标签层级、CSS 选择器、关键属性、文本截断示例与重复折叠标注。

use std::time::Duration;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

use serde_json::json;

/// 网页抓取超时（30 秒，与 web_fetch 一致）
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// 响应体上限（5MB，超限直接报错，不解析）
const FETCH_MAX_BYTES: usize = 5 * 1024 * 1024;

/// 结构输出截断上限（10KB，复用 truncate_text）
const MAX_OUTPUT_BYTES: usize = 10_240;

pub(crate) mod extractor;

use extractor::html_to_structure;

/// Web 结构提取工具
///
/// 复用 reqwest 连接池；`read_only = true`（只读，可并行 batch 调度）。
pub struct WebStructureTool {
    /// HTTP 客户端（复用连接池）
    client: reqwest::Client,
}

impl WebStructureTool {
    /// 创建实例（30s 超时）
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(FETCH_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self { client }
    }
}

impl Default for WebStructureTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl Tool for WebStructureTool {
    fn name(&self) -> &str {
        "web_structure"
    }

    fn description(&self) -> &str {
        "抓取指定 URL 并返回其 DOM 结构摘要（Markdown 格式），供编写爬虫代码使用。\
         只返回标签层级、CSS 选择器、关键属性（href/src/data-* 等）、文本截断示例与重复结构折叠标注，\
         不返回业务数据正文。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "目标网页 URL"
                }
            },
            "required": ["url"]
        })
    }

    fn read_only(&self) -> bool {
        true // 只读，可并行 batch 调度
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let url = match args["url"].as_str() {
            Some(u) => u,
            None => return ToolResult::error(&ctx.session_id, "缺少 url 参数"),
        };

        // 协议白名单：仅 http/https
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return ToolResult::error(
                &ctx.session_id,
                format!("仅支持 http/https 协议：{url}"),
            );
        }

        match self.client.get(url).send().await {
            Ok(resp) => {
                let status = resp.status();
                match resp.text().await {
                    Ok(html) => {
                        // 体积上限：超限直接报错，不解析
                        if html.len() > FETCH_MAX_BYTES {
                            return ToolResult::error(
                                &ctx.session_id,
                                format!(
                                    "响应体积超限（> {} 字节），拒绝解析",
                                    FETCH_MAX_BYTES
                                ),
                            );
                        }

                        let structure = html_to_structure(&html);
                        let truncated = super::truncate_text(&structure, MAX_OUTPUT_BYTES);
                        ToolResult::ok(
                            &ctx.session_id,
                            format!(
                                "HTTP {}\n\n{}",
                                status.as_u16(),
                                truncated
                            ),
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
                format!("网页抓取失败：{e}"),
            ),
        }
    }
}
