# 步骤 2：web_search 工具核心

> 文件：`src/agent/tool/builtin/web/search.rs`
> 依赖：[步骤 1](./01-config-searxng-url.md)（searxng_url 配置类型）

---

## 目标

实现 `WebSearchTool`：调用 SearXNG `GET /search?q=…&format=json`，将结果解析为 Markdown 列表返回；并抽离纯函数 `format_search_results` 便于单测。

---

## 模块结构

```
src/agent/tool/builtin/web/
└── search.rs    ← WebSearchTool + format_search_results
```

---

## 核心定义

```rust
//! web_search 工具：调用自托管 SearXNG 元搜索引擎 JSON API

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;
use super::{fetch_html, new_client};
use serde_json::json;

/// 默认返回条数
const DEFAULT_RESULT_LIMIT: usize = 10;
/// 单次返回条数上限（防上下文膨胀）
const MAX_RESULT_LIMIT: usize = 20;

/// 网页搜索工具
pub struct WebSearchTool {
    client: reqwest::Client,
    searxng_url: Option<String>,
}

impl WebSearchTool {
    /// 创建实例（searxng_url 为 None 时调用返回降级提示）
    pub fn new(searxng_url: Option<String>) -> Self { ... }
}

impl Default for WebSearchTool { ... }

#[async_trait::async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str { "web_search" }
    fn description(&self) -> &str { ... }
    fn schema(&self) -> serde_json::Value { ... }   // q 必填，num 可选
    fn read_only(&self) -> bool { true }
    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult { ... }
}

/// 纯函数：解析 SearXNG JSON 响应，格式化为 Markdown 结果列表
///
/// - `body`：SearXNG 返回的 JSON 文本
/// - `limit`：最多返回条数
/// 成功返回 Markdown；解析失败 / 无 results 返回 Err(描述)
pub(crate) fn format_search_results(body: &str, limit: usize) -> Result<String, String> { ... }
```

`schema()`：

```rust
json!({
    "type": "object",
    "properties": {
        "q":   { "type": "string",  "description": "搜索关键词" },
        "num": { "type": "integer", "description": "返回条数（默认 10，上限 20）" }
    },
    "required": ["q"]
})
```

`call()` 伪代码流程：

```rust
async fn call(&self, args, ctx) -> ToolResult {
    let q = args["q"].as_str()?;                       // 缺 q 返回 error
    let limit = parse_num(args["num"], DEFAULT_RESULT_LIMIT, MAX_RESULT_LIMIT);
    let Some(base) = &self.searxng_url else {
        return ToolResult::error(ctx.session_id, "未配置 SearXNG 实例，无法搜索");
    };
    let url = format!("{}/search?q={}&format=json", base.trim_end_matches('/'), urlencode(q));
    let (status, _content_type, body) = fetch_html(&self.client, &url, &ctx.session_id).await?;
    match format_search_results(&body, limit) {
        Ok(md) => ToolResult::ok(ctx.session_id, format!("HTTP {status}\n\n{md}")),
        Err(e) => ToolResult::error(ctx.session_id, e),
    }
}
```

`format_search_results` 输出形态：

```
1. [title](url)
   content 摘要
2. [title](url)
   content 摘要
```

---

## 调用关系

```
WebSearchTool.call
  ├─ new_client / fetch_html（复用 web/mod.rs）
  ├─ GET {searxng_url}/search?q=…&format=json
  └─ format_search_results（纯函数，可单测）
```

---

## 设计要点

1. **复用 `fetch_html` 而非另写请求**：`fetch_html` 已封装协议校验、5MB 上限、30s 超时与错误文案，搜索同样是一次受限 GET，直接复用避免重复（coding-rule §8）。content_type 字段对搜索无用，忽略即可。
2. **`format_search_results` 抽为纯函数**：网络与解析解耦，测试无需 mock HTTP 即可覆盖「正常结果 / 空结果 / 非法 JSON」分支。
3. **结果条数上限**：默认 10、上限 20，防止搜索结果撑爆上下文；超出部分丢弃（SearXNG 单页一般 ≤20）。
4. **未配置降级报错**：`searxng_url == None` 时返回明确错误文案，让 LLM 自我修正（转向 web_fetch / 用户提供 URL），而非 panic（coding-rule §3 错误向上传播）。
5. **`read_only = true`**：搜索无副作用，可进入并行 batch 调度，与 web_fetch / web_structure 一致。
