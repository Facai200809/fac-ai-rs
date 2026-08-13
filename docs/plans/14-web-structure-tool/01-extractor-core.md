# 步骤 01：依赖 + 结构提取纯函数核心

> 文件：`Cargo.toml`、`src/agent/tool/builtin/structure/extractor.rs`
> 依赖：无（基础类型 + 算法层）

---

## 目标

引入 `scraper` 依赖，并实现纯函数 `html_to_structure`——把任意 HTML 字符串解析为 DOM 树，经「签名比对 + 连续分组」的重复折叠与 Markdown 渲染，输出精简结构摘要。这是整个工具的可单测核心，不涉及网络。

**关键点**：结构输出必须含**关键属性**（href / src / name / type / value / data-* 等），并区分「字段身份属性（进签名）」与「数据值属性（只展示）」——否则 LLM 拿不到写爬虫所需的翻页/取值/表单信息（见设计文档 §3.4）。

---

## 模块结构

```
src/agent/tool/builtin/structure/
└── extractor.rs    ← 本步骤创建（SimpleNode + 常量 + signature/simplify/render + html_to_structure）
```

> 注意：本步骤先建 `extractor.rs`；`structure/mod.rs` 在步骤 02 创建。

---

## 核心定义

### 1. Cargo.toml — 新增依赖

```toml
# ── 工具 ──
scraper = "0.20"    # HTML DOM 解析（html5ever + selectors）
```

### 2. extractor.rs — 常量

```rust
//! 结构提取纯函数核心（HTML → 精简结构 Markdown）
//!
//! 等价移植自 structure.ts（Deno + cheerio），并扩展「关键属性」提取：
//! 解析 DOM → 递归简化 → 签名比对重复折叠 → Markdown 渲染。不涉及网络。

/// 文本示例截断长度（字符数，非字节）
const TEXT_PREVIEW_LEN: usize = 25;

/// 属性值截断长度（字符）
const ATTR_VALUE_LEN: usize = 40;

/// 结构树最大递归深度（防超深 DOM 撑大输出）
const MAX_DEPTH: usize = 8;

/// 重复折叠阈值：连续相同签名的 sibling 数量 >= 该值即折叠
const REPEAT_THRESHOLD: usize = 2;

/// 忽略标签：不进入结构树
const IGNORED_TAGS: &[&str] = &[
    "script", "style", "meta", "link", "noscript",
    "svg", "iframe", "video", "canvas",
];

/// 展示用关键属性（定位 + 语义 + 值样本；`data-*` 前缀匹配，其余精确匹配）
const SIGNIFICANT_ATTRS: &[&str] = &[
    "href", "src", "alt", "name", "type", "value",
    "placeholder", "role", "aria-label", "rel", "title",
];

/// 结构签名属性（「字段身份」属性，参与重复折叠判定）
///
/// - name / type：表单字段身份（`<input type=text name=q>` ≠ `<input type=password name=pass>`）
/// - role / aria-label：无障碍语义身份
/// - 不含 href / src / value / data-*：这些是「每条数据值」，纳入会破坏列表折叠
const IDENTITY_ATTRS: &[&str] = &["name", "type", "role", "aria-label"];
```

### 3. extractor.rs — 数据模型

```rust
/// 简化后的 DOM 节点（结构骨架，非业务数据正文）
pub(crate) struct SimpleNode {
    /// 标签名（小写）
    tag: String,
    /// id 属性
    id: Option<String>,
    /// class 列表
    classes: Option<Vec<String>>,
    /// 关键属性（非 id/class；值已截断，如 href="/products/1001"、data-id="1001"）
    attrs: Vec<(String, String)>,
    /// 直接文本预览（截断后，仅作字段含义示例）
    text_preview: Option<String>,
    /// 子节点
    children: Vec<SimpleNode>,
    /// 重复组的实际总数（None = 非重复组）
    repeated: Option<usize>,
}
```

### 4. extractor.rs — 函数签名

```rust
/// 将 HTML 字符串转换为精简结构 Markdown（工具与测试共用入口）
///
/// 解析 `body` → 递归简化 → 渲染 body 的直接子节点为 Markdown 列表。
/// 空页 / 不可解析时返回 `"_Empty or unparseable page._\n"`。
pub(crate) fn html_to_structure(html: &str) -> String { ... }

/// 计算节点签名：`tag|class|child_tags|identity_attrs(name/type/role/aria-label)`
///
/// identity_attrs 决定兄弟是否同构；href/src/value/data-* 不参与（否则列表无法折叠）。
fn signature(el: &scraper::ElementRef) -> String { ... }

/// 提取节点关键属性（SIGNIFICANT_ATTRS 精确匹配 + data-* 前缀，值截断）
fn extract_attrs(el: &scraper::ElementRef) -> Vec<(String, String)> { ... }

/// 递归简化节点（`depth` 用于 MAX_DEPTH 截断）
///
/// 忽略 IGNORED_TAGS 节点；提取直接文本预览与关键属性；对 children 做签名连续分组折叠。
/// 返回 None 表示该节点被忽略。
fn simplify(el: &scraper::ElementRef, depth: usize) -> Option<SimpleNode> { ... }

/// 提取节点的直接文本（只取直接子 Text 节点，等价 cheerio 的 contents()）
fn direct_text(el: &scraper::ElementRef) -> String { ... }

/// 按字符数截断文本，超出加 `…`；空串返回 None
fn truncate_chars(s: &str, max_chars: usize) -> Option<String> { ... }

/// 将 SimpleNode 渲染为 Markdown 列表项（递归）
fn render(node: &SimpleNode, depth: usize) -> String { ... }
```

---

## 调用关系

```
html_to_structure(html)
  └─ Html::parse_document(html) + Selector("body")
       └─ simplify(&body, 0)
            ├─ direct_text(el) → truncate_chars → text_preview
            ├─ extract_attrs(el) → attrs（href/src/name/type/value/data-* 等）
            ├─ signature(child)（预计算全部 children 签名）
            ├─ 连续分组 → 递归 simplify(child, depth+1) → repeated 标注
            └─ render(node, depth)（递归渲染，含 attrs）
```

---

## 设计要点

1. **`scraper` 是移植成本最低的解析库**：其 `ElementRef` 遍历模型与 cheerio 一一对应——`el.value().name()`（tag）、`el.value().attr(...)`、`el.children().filter_map(ElementRef::wrap)`（子元素）、`Node::Text`（直接文本）。`signature`/`simplify`/`render` 三步可直接从 TS 平移（ADR-019 决策 2）。

2. **签名预计算，O(n) 而非 TS 的 O(n²)**：TS 在内层 while 里重复调 `getSignature`；Rust 版本先 `sigs: Vec<String>` 一次算完，再扫连续相等区间，避免重复计算（ADR-019 决策 6）。

3. **关键属性分两池（核心修订）**：
   - `SIGNIFICANT_ATTRS`（展示）：href/src/alt/name/type/value/placeholder/role/aria-label/rel/title + `data-*`——让 LLM 看到翻页 href、取值 data-*、表单 name/type。
   - `IDENTITY_ATTRS`（进签名）：name/type/role/aria-label——让「不同字段」不被误折叠。
   - 权衡：`href`/`src`/`data-*` 是「每条数据值」，**只展示不进签名**；否则 24 张商品卡因 `data-id`/`href` 各异而无法折叠，回到上下文爆炸。

4. **字符截断与字节截断分离**：`truncate_chars` 用于文本预览（25 字符）与属性值（40 字符），与 `builtin::truncate_text`（字节截断，工具整体输出 10KB）职责不同，不重复。

5. **`MAX_DEPTH` 防超深嵌套**：`simplify` 的 `depth` 达到上限时停止递归子节点（保留该节点 text_preview/attrs，children 置空）。

6. **一期用常量，不暴露为工具参数**：`TEXT_PREVIEW_LEN` / `ATTR_VALUE_LEN` / `MAX_DEPTH` 先用内部常量 + 合理默认，schema 仅暴露 `url`（coding-rule §8 反对过度设计）。

7. **纯函数可独立测试**：`html_to_structure` 不依赖网络/配置，输出确定性字符串，步骤 04 可脱离工具层直接断言。
