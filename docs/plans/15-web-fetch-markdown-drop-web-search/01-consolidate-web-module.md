# 步骤 01：模块归并（structure/ 更名 web/ + 抽取共享 helper）

> 文件：`src/agent/tool/builtin/web/`（原 `structure/` 更名）、`src/agent/tool/builtin/mod.rs`
> 依赖：无

---

## 目标

把 `structure/` 目录更名 `web/`，为后续纳入 `web_fetch`、`html_to_markdown` 做准备；同时抽取三个共享工具（fetch 脚手架、直接文本提取、忽略标签常量）到 `web/mod.rs`，消除 `web_structure` 与（后续）`web_fetch` 的重复代码。

---

## 模块结构

```
src/agent/tool/builtin/
├── web/              ← 原 structure/ 更名
│   ├── mod.rs        ← 本步骤重写：共享 SKIP_TAGS + direct_text + fetch_html；声明 structure 子模块
│   └── structure.rs  ← 原 structure/extractor.rs 更名 + 并入 WebStructureTool
└── mod.rs            ← pub mod structure → pub mod web；注册路径更新
```

---

## 核心定义

### 1. web/mod.rs — 共享工具

```rust
//! Web 工具模块（web_structure + web_fetch）
//!
//! 归并 web 相关的抓取与解析工具，共享 fetch 脚手架、直接文本提取、忽略标签。

use crate::agent::tool::ToolContext;
use crate::shared::schema::chat::ToolResult;
use scraper::{ElementRef, Node};

pub(crate) mod structure;
pub use structure::WebStructureTool;

/// 忽略标签：不进入结构树 / Markdown 输出（structure 与 markdown 共用）
pub(crate) const SKIP_TAGS: &[&str] = &[
    "script", "style", "meta", "link", "noscript",
    "svg", "iframe", "video", "canvas", "template",
];

/// 提取节点的直接文本（只取直接子 Text 节点，等价 cheerio 的 contents()）
///
/// 被 structure.rs 与 markdown.rs 复用。
pub(crate) fn direct_text(el: &ElementRef) -> String {
    // 遍历 el.children()，Node::Text 分支 trim 后拼接
    ...
}

/// 抓取 URL，返回 (HTTP 状态码, 原始响应体)；含协议校验与 5MB 上限
///
/// 被 WebStructureTool 与 WebFetchTool 复用。
pub(crate) async fn fetch_html(
    client: &reqwest::Client,
    url: &str,
    session_id: &str,
) -> Result<(u16, String), ToolResult> {
    // 1. 协议校验（http/https）
    // 2. client.get(url).send()
    // 3. resp.text() + 检查 5MB 上限
    // 返回 Ok((status, html)) 或 Err(ToolResult::error(...))
    ...
}

/// 网页抓取超时（30 秒）
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// 原始响应体上限（5MB）
const FETCH_MAX_BYTES: usize = 5 * 1024 * 1024;
```

### 2. web/structure.rs — 原 extractor.rs 更名 + 并入 WebStructureTool

```rust
//! web_structure 工具 + 结构提取纯函数

use super::{direct_text, fetch_html, SKIP_TAGS};
use scraper::{ElementRef, Html, Selector};

// 原 structure/extractor.rs 内容迁移（html_to_structure + SimpleNode + signature + simplify + render + truncate_chars + 常量）
// 变化点：
//   - IGNORED_TAGS → super::SKIP_TAGS（复用共享常量）
//   - direct_text → super::direct_text（复用共享函数）
//   - 原 structure/mod.rs 的 WebStructureTool 迁入本文件
pub(crate) fn html_to_structure(html: &str) -> String { ... }

pub struct WebStructureTool { client: reqwest::Client }
#[async_trait::async_trait]
impl Tool for WebStructureTool {
    // call() 内 fetch 部分改为 super::fetch_html(&self.client, url, &ctx.session_id)
    ...
}
```

### 3. builtin/mod.rs — 登记更名

```rust
// 修改前
pub mod structure;
// 修改后
pub mod web;
```

注册处：

```rust
registry.register(Arc::new(web::WebStructureTool::new()));  // 原 structure::WebStructureTool
```

---

## 调用关系

```
builtin/mod.rs
  └─ registry.register(web::WebStructureTool::new())
       └─ WebStructureTool::call
            ├─ super::fetch_html(&self.client, url, session_id)   ← 共享
            └─ html_to_structure(&html)                            ← structure.rs 纯函数
                 └─ super::direct_text / super::SKIP_TAGS          ← 共享
```

---

## 设计要点

1. **更名动机**：`structure` 只承载 web_structure；归并后 `web` 承载 `web_structure` + `web_fetch` + `html_to_markdown`，语义更准确（ADR-020 决策 3）。

2. **共享 helper 上提到 mod.rs**：`fetch_html`（协议 + 5MB + GET）、`direct_text`（直接文本）、`SKIP_TAGS`（忽略标签）是 web_structure 与 web_fetch 的骨架级重复，上提到 `web/mod.rs` 供各子模块经 `super::` 复用（coding-rule §8 复用优先）。

3. **`SKIP_TAGS` 统一为 10 个（含 `template`）**：structure 原 `IGNORED_TAGS` 无 `template`，markdown 需要；统一后对 structure 加 `template` 无害（模板内容本就不应出现在结构里）。

4. **`fetch_html` 返回 `Result<(u16, String), ToolResult>`**：把「协议校验/抓取/5MB」的错误前置成 `ToolResult`，两个 Tool 各自做后处理（structure 截断、fetch 转 markdown + 200k），避免错误处理重复。

5. **`re-export`（`pub use structure::WebStructureTool`）**：让 `builtin/mod.rs` 注册路径稳定为 `web::WebStructureTool`，后续 `web::WebFetchTool` 同理。
