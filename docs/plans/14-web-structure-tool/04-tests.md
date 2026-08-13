# 步骤 04：纯函数单元测试

> 文件：`src/test/unit/web_structure.rs`、`src/test/unit/mod.rs`
> 依赖：[步骤 01](./01-extractor-core.md)（依赖 `html_to_structure`）

---

## 目标

为 `html_to_structure` 纯函数补齐单元测试，覆盖重复折叠、关键属性展示、表单字段不折叠、文本截断、忽略标签、深度限制、空页兜底七类核心行为。

---

## 模块结构

```
src/test/unit/
├── mod.rs              ← 本步骤修改（pub mod web_structure）
└── web_structure.rs    ← 本步骤创建（纯函数单测）
```

---

## 核心定义

### 1. mod.rs — 登记

```rust
pub mod web_structure;
```

### 2. web_structure.rs — 测试用例（中文命名）

```rust
//! web_structure 结构提取纯函数测试

use crate::agent::tool::builtin::structure::extractor::html_to_structure;

/// 商品列表页 fixture（3 个同构 product-card + 分页 + 搜索表单）
fn product_list_html() -> String { ... }

/// 搜索表单 fixture（2 个不同 name/type 的 input + 1 个 button）
fn search_form_html() -> String { ... }

#[test]
fn 商品列表页折叠同构卡片并标注重复次数() { ... }

#[test]
fn 链接与图片输出关键属性_href_src_data() { ... }

#[test]
fn 不同字段的表单输入不折叠() { ... }

#[test]
fn 文本预览截断到二十五字符() { ... }

#[test]
fn 忽略脚本样式等噪声标签() { ... }

#[test]
fn 超深嵌套在最大深度处停止递归() { ... }

#[test]
fn 空页返回兜底提示() { ... }
```

---

## 断言要点（示意）

1. **折叠**：`product_list_html()` 输出包含 `<div.product-card` **(×3, 1 sample shown)**——尽管三张卡的 `data-id` / `href` 各不相同，仍应折叠（证明值属性不进签名）。
2. **关键属性展示**：输出含 `href="/products/1001"`、`data-id="1001"`、`src="/img/1001.jpg"`、`data-price="8999"`、`aria-label="Pagination"` 等属性片段。
3. **表单字段不折叠**：`search_form_html()` 中 `<input type="text" name="q">` 与 `<input type="password" name="pass">` **不**出现 `×2` 折叠，且各自带 `type` / `name` 属性。
4. **截断**：长文本节点输出含 `…`，长度不超过 `TEXT_PREVIEW_LEN + 1`；长属性值截断到 `ATTR_VALUE_LEN + 1`。
5. **忽略标签**：输入含 `<script>` / `<style>` / `<svg>`，输出中不出现对应 `<script` / `<style` / `<svg` 节点。
6. **深度限制**：生成 `MAX_DEPTH + 3` 层嵌套 `<div>`，输出最深节点不再展开子节点。
7. **空页**：`html_to_structure("")` 与无 body 输入均返回 `"_Empty or unparseable page._\n"`。

---

## 设计要点

1. **测试归口 `src/test/unit/`**：纯函数无 IO，放 unit 目录（test-rule §1）；新增文件在 `mod.rs` 登记（test-rule §3）。

2. **只测 `html_to_structure` 端到端**：折叠/属性/截断/忽略/深度均通过公共入口断言输出字符串覆盖，不直接测私有 `simplify`/`render`（避免为测试放大 `pub` 可见面）。

3. **属性与折叠的耦合测试是本次修订重点**：`商品列表页折叠` 与 `不同字段的表单输入不折叠` 两个用例成对出现，锚定「值属性不进签名、身份属性进签名」的核心语义，防止后续实现把 href/data-* 误加进签名或漏掉 name/type。

4. **fixture 私有复用**：`product_list_html()` / `search_form_html()` 作为文件内私有工厂，多用例共享（test-rule §3 复用原则）。

5. **可脱离网络/Deno 运行**：纯函数测试不依赖网络与 Deno 二进制，`cargo test --lib` 可稳定跑通。

6. **网络抓取路径不在本步骤覆盖**：`WebStructureTool::call` 的 fetch 分支依赖外部网络，单测用 Mock 收益低、成本高；抓取行为由 `cargo build` + 手工 CLI 验证兜底（步骤 05 验收）。
