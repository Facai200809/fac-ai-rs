# 步骤 05：单元测试

> 文件：`src/test/unit/markdown.rs`（新增）、`src/test/unit/mod.rs`、`src/test/unit/web_structure.rs`、`src/test/unit/builtin_tools.rs`、`src/test/unit/agent_repl.rs`、`src/test/unit/config.rs`
> 依赖：[步骤 01](./01-consolidate-web-module.md)～[步骤 04](./04-web-fetch-migrate.md)

---

## 目标

为 `html_to_markdown` 纯函数补齐单测；更新 `web_structure` 测试的 import 路径（模块更名）；清理 `web_search` 相关测试与 `search_api_key` 字面量；更新内置工具注册数量断言。

---

## 模块结构

```
src/test/unit/
├── mod.rs              ← 登记 pub mod markdown
├── markdown.rs         ← 新增：html_to_markdown 单测
├── web_structure.rs    ← import 路径 structure::extractor → web::structure
├── builtin_tools.rs    ← 删 WebSearchTool 测试 + import；更新注册数量
├── agent_repl.rs       ← 删 search_api_key 字面量；更新注册数量与 web_search 断言
└── config.rs           ← 删 search_api_key 字面量
```

---

## 核心定义

### 1. mod.rs — 登记

```rust
pub mod markdown;
```

### 2. markdown.rs — 测试用例（中文命名）

```rust
//! html_to_markdown HTML → Markdown 纯函数测试

use crate::agent::tool::builtin::web::markdown::html_to_markdown;

#[test]
fn 标题与段落转换为markdown() { ... }       // h1/h2/p → #/##/段落
#[test]
fn 链接与图片保留属性() { ... }             // a → [text](href)，img → ![alt](src)
#[test]
fn 强调与行内代码转换() { ... }             // strong/em/code
#[test]
fn 列表有序无序转换() { ... }               // ul/ol/li
#[test]
fn 代码块与表格转换() { ... }               // pre/table（GFM）
#[test]
fn 忽略脚本样式等噪声() { ... }             // script/style/noscript 不出现在输出
#[test]
fn 不折叠重复结构() { ... }                 // 3 个同构卡片全量保留，不出现「×3 1 sample shown」
#[test]
fn 文本不截断() { ... }                     // 长文本完整保留，无省略号
```

### 3. web_structure.rs — import 路径更新

```rust
// 修改前
use crate::agent::tool::builtin::structure::extractor::html_to_structure;
// 修改后
use crate::agent::tool::builtin::web::structure::html_to_structure;
```

### 4. builtin_tools.rs — 删除与更新

- 删除 `use crate::agent::tool::builtin::search::{WebFetchTool, WebSearchTool};` 中的 `WebSearchTool`（`WebFetchTool` 随模块迁移改为 `web::WebFetchTool`）
- 删除 `web_search未配置返回错误` / `web_search缺少query参数` 测试、以及其它构造 `WebSearchTool::new()` 的语句
- `register_builtin_tools未配置key注册九工具` 改为三参调用，断言 `registry.len() == 11`，删除 `web_search` 相关注释与断言
- 删除 `register_builtin_tools配置key注册web_search` 整个测试

### 5. agent_repl.rs / config.rs — 删除字段引用

- 删除测试构造配置里的 `search_api_key: None` 字段
- `工具清单_包含全部内置工具`：断言 `entries.len() == 11`，删除 `assert!(!names.contains("web_search"))`

---

## 断言要点（示意）

1. **Markdown 转换**：`html_to_markdown("<h1>标题</h1><p>正文</p>")` 输出含 `# 标题` 与 `正文`。
2. **链接属性保留**：`<a href="/x">X</a>` → `[X](/x)`。
3. **不折叠**：3 个 `<div class="card">` 全部出现在输出（`matches("card").count() == 3`），且不含 `1 sample shown`。
4. **不截断**：超过 25 字符的文本完整保留（不含 `…`）。
5. **忽略标签**：输入含 `<script>`，输出不含 `<script`。

---

## 设计要点

1. **测试归口 `src/test/unit/`**：纯函数无 IO，放 unit 目录（test-rule §1）；新增文件在 `mod.rs` 登记。

2. **「不折叠」「不截断」是对照性测试**：锚定 `html_to_markdown` 与 `web_structure` 的语义差异——web_structure 折叠/截断，html_to_markdown 全量保留，防止实现误用折叠/截断逻辑。

3. **模块更名连带测试 import 更新**：步骤 01 更名 `structure`→`web`，本步骤同步更新 `web_structure.rs` 的 import 路径，保证 `cargo test --lib` 全绿。

4. **删除测试与代码同步**：步骤 02/04 删代码，本步骤删测试与配置字面量；删除 `web_search` 注册测试后，注册数量由「未配置 11 / 配置 12」变为「固定 11」。

5. **网络抓取路径不单测**：`WebFetchTool::call` 的 fetch 分支依赖外部网络，单测用 Mock 收益低；抓取行为由 `cargo build` + 手工 CLI 验证兜底（步骤 06 验收）。
