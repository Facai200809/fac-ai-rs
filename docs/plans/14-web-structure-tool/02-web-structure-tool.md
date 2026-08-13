# 步骤 02：WebStructureTool 工具实现

> 文件：`src/agent/tool/builtin/structure/mod.rs`
> 依赖：[步骤 01](./01-extractor-core.md)（依赖 `html_to_structure`）

---

## 目标

实现 `WebStructureTool`（`Tool` trait），把「抓取 URL → 结构提取 → 输出截断」封装为可注册的内置工具。工具内部 fetch，HTML 永不进入 LLM 上下文。

---

## 模块结构

```
src/agent/tool/builtin/structure/
├── mod.rs          ← 本步骤创建（WebStructureTool + Tool trait）
└── extractor.rs    ← 步骤 01（html_to_structure 纯函数）
```

---

## 核心定义

### 1. mod.rs — 模块头与常量

```rust
//! 结构提取工具（web_structure）——ADR-019
//!
//! 抓取指定 URL 并返回其 DOM 结构摘要（Markdown），供 LLM 据结构编写爬虫代码。
//! 返回「结构」而非「正文」：只含标签层级、CSS 选择器、文本截断示例与重复折叠标注。

/// 网页抓取超时（30 秒，与 web_fetch 一致）
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// 响应体上限（5MB，超限直接报错，不解析）
const FETCH_MAX_BYTES: usize = 5 * 1024 * 1024;

/// 结构输出截断上限（10KB，复用 truncate_text）
const MAX_OUTPUT_BYTES: usize = 10_240;

mod extractor;
use extractor::html_to_structure;
```

### 2. mod.rs — 工具结构体

```rust
/// Web 结构提取工具
///
/// 复用 reqwest 连接池；`read_only = true`（只读，可并行 batch 调度）。
pub struct WebStructureTool {
    /// HTTP 客户端（复用连接池）
    client: reqwest::Client,
}

impl WebStructureTool {
    /// 创建实例（30s 超时）
    pub fn new() -> Self { ... }
}

impl Default for WebStructureTool {
    fn default() -> Self { ... }
}
```

### 3. mod.rs — Tool trait 实现

```rust
#[async_trait::async_trait]
impl Tool for WebStructureTool {
    fn name(&self) -> &str {
        "web_structure"
    }

    fn description(&self) -> &str {
        "抓取指定 URL 并返回其 DOM 结构摘要（Markdown 格式），供编写爬虫代码使用。\
         只返回标签层级、CSS 选择器、文本截断示例与重复结构折叠标注，不返回业务数据正文。"
    }

    fn schema(&self) -> serde_json::Value {
        serde_json::json!({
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
        // 1. 校验 url 参数存在 + http/https 协议
        // 2. GET 抓取（client.get(url).send()）
        // 3. 读取响应体，检查字节长度 > FETCH_MAX_BYTES 则报错
        // 4. html_to_structure(&html)
        // 5. truncate_text(&structure, MAX_OUTPUT_BYTES)（复用 builtin::truncate_text）
        // 6. ToolResult::ok(session_id, structure) / ToolResult::error
        ...
    }
}
```

---

## 调用关系

```
ToolRegistry.get("web_structure")
  └─ WebStructureTool::call(args, ctx)
       ├─ 校验 url（http/https）
       ├─ client.get(url).send() → resp
       ├─ resp.text() → html（检查 5MB 上限）
       ├─ html_to_structure(&html)      ← 步骤 01 纯函数
       ├─ truncate_text(&structure, 10KB) ← 复用 builtin::truncate_text
       └─ ToolResult::ok / error
```

---

## 设计要点

1. **复用 `reqwest` 与 30s 超时**：与 `web_fetch` / `http_request` 同款 `reqwest::Client::builder().timeout(...)`，连接池复用，不另建网络栈。

2. **复用 `builtin::truncate_text`（字节截断）**：输出截断走既有 `super::truncate_text`（`pub(crate)`，本模块可直接引用），与 data/http/search 工具口径一致；不另写截断函数（复用优先）。

3. **5MB 体积上限在解析前拦截**：结构提取需要完整 HTML 才能建树，所以抓取上限比 `web_fetch` 的 10KB 宽松（5MB），但解析后的**输出**仍截断到 10KB——原始 HTML 只在 Rust 进程内流动，不进上下文、不落盘。

4. **协议白名单 http/https**：非 `http(s)` 直接 `ToolResult::error`，与 `web_fetch` 一致；一期不做域名白名单（对齐 web_fetch，ADR-019 负面后果已记录 SSRF 缓解）。

5. **`read_only = true` 并行调度**：结构提取无副作用，交由 LoopEngine 只读组 `join_all` 并行执行，多页面结构批量探测性能更好。

6. **错误走 `ToolResult::error`（`is_error = true`）**：抓取失败/超限/空页均返回可恢复错误，让 LLM 自我修正（换 URL / 重试），不 panic、不中断 loop（agent-contract §3）。
