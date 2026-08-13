# 步骤 03：html_to_markdown 纯函数

> 文件：`src/agent/tool/builtin/web/markdown.rs`、`src/agent/tool/builtin/web/mod.rs`
> 依赖：[步骤 01](./01-consolidate-web-module.md)（依赖 `super::direct_text` / `super::SKIP_TAGS`）

---

## 目标

实现纯函数 `html_to_markdown`：用 `scraper` 把 HTML 完整转换为 Markdown（格式压缩），**不做文本裁剪、不做重复折叠**，保留正文与结构（标题/链接/图片/列表/代码块/表格等）。复用 `web/mod.rs` 的 `direct_text` 与 `SKIP_TAGS`。

---

## 模块结构

```
src/agent/tool/builtin/web/
├── mod.rs          ← 本步骤修改（pub(crate) mod markdown; 登记）
└── markdown.rs     ← 本步骤创建（html_to_markdown + render_node/render_children）
```

---

## 核心定义

### 1. mod.rs — 登记

```rust
pub(crate) mod markdown;
```

### 2. markdown.rs — 函数签名

```rust
//! HTML → Markdown 格式压缩（不裁剪、不折叠）
//!
//! 复用 scraper 解析，把常用 HTML 标签映射为 Markdown，完整保留正文与结构。

use super::{direct_text, SKIP_TAGS};
use scraper::{ElementRef, Html, Node, Selector};

/// 将 HTML 字符串转换为 Markdown（工具与测试共用入口）
///
/// 完整保留正文与结构，不做文本截断与重复折叠。
pub(crate) fn html_to_markdown(html: &str) -> String { ... }

/// 递归渲染元素的子节点
fn render_children(el: &ElementRef, out: &mut String) { ... }

/// 递归渲染单个元素（按标签分发到对应 Markdown 生成器）
fn render_node(el: &ElementRef, out: &mut String) { ... }
```

### 3. markdown.rs — 标签映射表

| HTML 标签 | Markdown 输出 | 块级/行内 |
|-----------|--------------|:---:|
| `h1`~`h6` | `#`~`######` + 文本 | 块级 |
| `p` | 文本 + 空行 | 块级 |
| `a` | `[text](href)`（无 href 则输出 text） | 行内 |
| `img` | `![alt](src)` | 行内 |
| `strong` / `b` | `**text**` | 行内 |
| `em` / `i` | `*text*` | 行内 |
| `code` | `` `text` `` | 行内 |
| `pre` | ` ```\n 文本\n``` ` | 块级 |
| `br` | `\n` | 行内 |
| `ul` | 每项 `- ` | 块级 |
| `ol` | 每项 `1. ` | 块级 |
| `li` | 列表项文本（嵌套时缩进） | 块级 |
| `blockquote` | `> ` 前缀 | 块级 |
| `table` | GFM 表格（表头 + 分隔行 + 数据行） | 块级 |
| `div`/`section`/`article`/`header`/`footer`/`nav`/`main` | 递归子节点（块级容器） | 块级 |
| `span` | 递归子节点（行内容器） | 行内 |
| 文本节点 | 原样（压缩连续空白） | — |
| `SKIP_TAGS` | 跳过 | — |

---

## 调用关系

```
html_to_markdown(html)
  └─ Html::parse_document(html) + Selector("body")
       └─ render_children(&body, &mut out)
            └─ render_node(el, out)   // 按标签分发
                 ├─ 块级 → 递归子节点 + "\n\n"
                 ├─ 行内 → 递归子节点（不插空行）
                 ├─ 文本 → super::direct_text / 原样
                 └─ SKIP_TAGS → 跳过
```

---

## 设计要点

1. **复用 `super::direct_text` 与 `super::SKIP_TAGS`**：与 `web_structure` 共用直接文本提取与忽略标签常量，消除重复（ADR-020 决策 3 / coding-rule §8）。

2. **与 web_structure 的差异是「保留全部」而非「折叠裁剪」**：`web_structure` 输出结构（签名折叠 + 25 字符截断），`html_to_markdown` 输出完整正文（不折叠、不截断），两者职责正交（ADR-020 理由 4）。

3. **块级/行内区分决定空行策略**：块级元素（标题/段落/列表/代码块/表格）渲染后追加空行形成段落；行内元素（链接/强调/行内代码）不追加空行，避免 Markdown 被拆碎。

4. **表格用 GFM 语法**：LLM 对 GFM 表格的 selector 生成准确率高，且 Markdown 渲染友好；表头行 + `| --- |` 分隔行 + 数据行。

5. **纯函数可独立测试**：`html_to_markdown` 不依赖网络/配置，输出确定性字符串，步骤 05 可脱离工具层直接断言。
