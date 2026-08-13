# 步骤 04：web_fetch 迁入 web/ + 改造 + 删除 search 模块

> 文件：`src/agent/tool/builtin/web/fetch.rs`（新增）、`src/agent/tool/builtin/web/mod.rs`、`src/agent/tool/builtin/mod.rs`、`src/agent/tool/builtin/search.rs`（删除）
> 依赖：[步骤 01](./01-consolidate-web-module.md)、[步骤 03](./03-html-to-markdown.md)

---

## 目标

把 `WebFetchTool` 从 `search.rs` 迁入 `web/fetch.rs`，改造为「HTML → Markdown 压缩 + 200KB 上限 + 超限引导」；随后删除已清空的 `search.rs` 与 `pub mod search`。

---

## 模块结构

```
src/agent/tool/builtin/
├── web/
│   ├── mod.rs      ← 本步骤修改（pub(crate) mod fetch; + pub use fetch::WebFetchTool）
│   └── fetch.rs    ← 本步骤创建（WebFetchTool）
├── mod.rs          ← 删 pub mod search + 删 search::WebFetchTool 注册，改 web::WebFetchTool
└── search.rs       ← 本步骤删除（web_fetch 迁走后文件清空）
```

---

## 核心定义

### 1. web/fetch.rs — WebFetchTool

```rust
//! web_fetch 工具：抓取 URL，HTML → Markdown 压缩后返回（不裁剪、不折叠）

use super::{fetch_html, markdown::html_to_markdown};
use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

/// Markdown 输出上限（200KB，超限返回引导提示）
const FETCH_MARKDOWN_MAX_BYTES: usize = 200 * 1024;

/// 超限引导提示（一行，引导 LLM 走 web_structure + run_script 提取）
const OVERSIZE_HINT: &str =
    "目标过大超限，请根据 web_structure 信息编写爬虫提取数据到 json 后再按需使用！";

pub struct WebFetchTool {
    client: reqwest::Client,   // 复用连接池，30s 超时
}

impl WebFetchTool {
    pub fn new() -> Self { ... }
}

#[async_trait::async_trait]
impl Tool for WebFetchTool {
    fn name(&self) -> &str { "web_fetch" }

    fn description(&self) -> &str {
        "抓取指定 URL 的网页内容，HTML 转换为 Markdown 返回（保留结构、不裁剪正文）。\
         输出超过 200KB 时返回引导提示，建议改用 web_structure 编写爬虫提取数据。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": { "url": { "type": "string", "description": "要抓取的网页 URL" } },
            "required": ["url"]
        })
    }

    fn read_only(&self) -> bool { true }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        // 1. 校验 url 参数
        // 2. let (status, html) = super::fetch_html(&self.client, url, &ctx.session_id).await?
        // 3. 内容类型判断：text/html → html_to_markdown(&html)；否则原样返回 html
        // 4. 若输出 > FETCH_MARKDOWN_MAX_BYTES → ToolResult::ok(session_id, OVERSIZE_HINT)
        // 5. 否则 ToolResult::ok(session_id, format!("HTTP {status}\n\n{content}"))
        ...
    }
}
```

### 2. web/mod.rs — 登记与 re-export

```rust
pub(crate) mod fetch;
pub use fetch::WebFetchTool;
```

### 3. builtin/mod.rs — 删除 search 模块

```rust
// 删除
pub mod search;

// 注册处删除 search::WebFetchTool，改为（若尚无）web::WebFetchTool
registry.register(Arc::new(web::WebFetchTool::new()));
```

### 4. search.rs — 整体删除

`web_fetch` 迁出、`web_search` 已删（步骤 02）后，`search.rs` 无内容，删除文件。

---

## 调用关系

```
ToolRegistry.get("web_fetch")
  └─ WebFetchTool::call(args, ctx)
       ├─ super::fetch_html(&self.client, url, session_id)   ← 步骤 01 共享
       ├─ super::markdown::html_to_markdown(&html)           ← 步骤 03 纯函数（text/html 时）
       ├─ content.len() > 200KB → ToolResult::ok(OVERSIZE_HINT)
       └─ ToolResult::ok(session_id, "HTTP {status}\n\n{content}")
```

---

## 设计要点

1. **复用 `super::fetch_html`**：协议校验 + 5MB 上限 + GET 由步骤 01 共享 helper 承担，`WebFetchTool` 只做后处理（content-type 判断 + markdown 转换 + 200k 上限）。

2. **输出上限 200KB 是 Markdown 的字节数，非原始 HTML**：原始 HTML 允许到 5MB（fetch_html 已拦），最终 Markdown 超 200KB 即返回引导提示，保证正文不撑爆上下文（ADR-020 决策 2）。

3. **超限提示是 `ToolResult::ok`（不是 error）**：语义是「内容太大，换策略」，不是「抓取失败」，让 LLM 按提示转向 `web_structure` + `run_script`，而非把超限当错误重试。

4. **超限提示文案固定一行**：直接复用 ADR-020 指定文案，延续「LLM 不读大数据」的 PaE 哲学。

5. **内容类型判断**：`text/html`（含 `application/xhtml+xml`）走 `html_to_markdown`；其余（JSON/纯文本等）原样返回。Content-Type 缺失时默认按 HTML 处理（与现状一致）。

6. **删除 `search` 模块**：`web_search` 已删、`web_fetch` 迁出后，`search.rs` 为空，整体删除，`web` 模块成为唯一 web 工具承载点（ADR-020 决策 3）。
