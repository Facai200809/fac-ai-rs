# Web Structure 结构提取工具方案设计

> 本文档基于「LLM 写爬虫、沙箱执行、数据旁路」的 Program-aided Extraction（PaE）范式，给出结构提取工具（Structure Extractor）在 FacAI 项目中的 **Rust 原生落地设计**——将对话中产生的 Deno TS 实现（`structure.ts`，基于 cheerio）等价移植为 Rust 内置工具。
>
> **文档性质**：方案设计（现状对齐 + 移植映射 + 设计决策）。设计确认后，由 `/facai-decision` 建档为 ADR，由 `/facai-plan` 拆分为实现计划。

---

## 〇、定位与背景

### 0.1 核心范式：LLM 不读数据，只读结构、只写代码

传统「抓全文 → 塞 Prompt」会在页面变多时让上下文线性爆炸；截断又会丢信息。本方案把 LLM 从数据管道里彻底移出去：

```
传统：网页 → 全文抓取 → 塞进 Prompt → LLM 直接读数据
本方案：网页 → 结构提取 → 精简 Markdown → LLM 只看结构写爬虫代码 → 沙箱执行 → 数据落盘
```

三条数据流铁律：

1. **结构下行**：网页 → 结构工具 → LLM，只传 DOM 骨架 + 选择器，不含业务数据正文
2. **代码下行**：LLM → Deno 沙箱（`run_script`），只传可执行 TS 代码
3. **数据旁路上行**：沙箱执行结果落盘 workspace，只把摘要/schema 回给 LLM

核心收益：原始 HTML 几万 token → 结构 Markdown 百级 token（压缩率 95%+），且 LLM 全程零接触业务数据，无幻觉、无上下文污染。

### 0.2 本项目现状（FacAI 已具备的拼图）

| 已有能力 | 位置 | 在本方案中的角色 |
|---------|------|----------------|
| `run_script`（Deno 沙箱） | `src/agent/tool/builtin/script/` | 「代码下行 + 数据旁路」执行端：跑 LLM 生成的爬虫，fetch + cheerio/linkedom + 写 workspace |
| `web_fetch` | `src/agent/tool/builtin/search.rs` | 现有「取证」工具：抓 URL → 正则剥标签 → 纯文本（10KB 截断） |
| `http_request` | `src/agent/tool/builtin/http.rs` | 受限 HTTP 调用（域名白名单） |
| `read_data` / `write_data` | `src/agent/tool/builtin/data.rs` | 数据旁路落盘后的抽样读取 |
| `Tool` trait + `ToolRegistry` | `src/agent/tool/` | 新工具统一挂载点 |

**缺口**：缺少「结构下行」的第一环——一个把「任意 URL → 精简结构 Markdown」做成原子的工具。`web_fetch` 只输出纯文本、且用正则剥标签（无 DOM 树、无选择器、无重复折叠），无法支撑「LLM 据结构写爬虫」。

### 0.3 为什么 TS → Rust

对话中的 `structure.ts` 是 Deno + cheerio 实现。落到本项目必须改为 **原生 Rust**，理由：

- `structure.ts` 是「结构工具」本体，不是「LLM 生成的爬虫」。爬虫由模型现写、跑在 Deno 沙箱里（保持动态、可沙箱化）；而结构工具是**平台固定能力**，应由 Rust 实现，纳入 `Tool` trait 统一注册/注入/审计，不占用沙箱、不依赖外部 Deno 进程、冷启动无开销。
- 复用 Rust 侧现成的 `reqwest` 连接池、`truncate_text`、超时/体积约束，与 `web_fetch` / `http_request` 一致。
- 纯函数式核心（`html → 结构 Markdown`）在 Rust 侧更易单测、更可审计。

> 关键边界：**只有「结构提取」这一个是 Rust 工具；「爬虫脚本」仍由 LLM 生成、仍跑在 Deno 沙箱。** TS 的 cheerio 用法由 `scraper` 等价替换，Deno 运行时在这里不参与。

---

## 一、整体设计

### 1.1 工具职责

新增内置工具 **`web_structure`**：

> 输入：目标 URL；输出：该页面的精简结构 Markdown（DOM 骨架 + 选择器 + 关键属性 + 截断文本示例 + 重复折叠标注）。**返回的是「结构」，不是「正文」。**

一句话：`web_structure` 之于「写爬虫」，等价于 `web_search` 之于「发现」、`web_fetch` 之于「取证」。

### 1.2 数据流（与既有工具协同）

```
LLM 判断任务需要抓数据
   │
   ├─(1) web_structure(url)          → 结构 Markdown（Rust 抓取 + 解析，~百级 token）
   │
   ├─(2) 据结构写 TS 爬虫代码
   │
   ├─(3) run_script(code)            → Deno 沙箱 fetch 目标页 + cheerio 提取 + 写 workspace/data.json
   │
   ├─(4) read_data(data.json, 前 N 行) → 抽样校验 schema / 条数（不读全量）
   │
   └─(5) 据 schema + 样本写 HTML 报告模板 → run_script 渲染 → 最终产物
```

LLM 全程只见（1）的结构、（4）的样本摘要，不见任何一页正文。

---

## 二、核心设计决策

### 决策 1：原生 Rust 实现，不借道 Deno

| 备选 | 优点 | 缺点 | 结论 |
|------|------|------|------|
| **A. Rust 内置工具（`scraper` 解析）** | 平台固定能力，纳入 Tool 统一管线；无外部进程；连接池/截断复用；易单测 | 需引入 HTML 解析依赖 | ✅ 采纳 |
| B. 复用 Deno 跑 `structure.ts` | 零移植成本 | 平台能力被塞进沙箱脚本，违反「结构工具=平台能力」定位；多一次 Deno 冷启动；无法走 Rust 侧统一约束 | 放弃 |

### 决策 2：HTML 解析库选型 `scraper`

| 备选 | 特点 | 结论 |
|------|------|------|
| **`scraper`** | 包装 html5ever + selectors；提供 `ElementRef`/`Node` 树遍历、属性/文本读取，API 最接近 cheerio；生态最成熟 | ✅ 采纳 |
| `html5ever`（裸用） | 底层流式解析器，需自建树适配（rcdom） | 过重，本场景不需要 |
| `lol_html` | 流式、偏改写/过滤，不适合随机树遍历 | 不适用 |
| `kuchiki` | 类似 scraper 但维护度下降 | 不选 |

`scraper` 的 `ElementRef` 遍历模型与 TS 的 `cheerio` 一一对应（`children()` + `ElementRef::wrap` + `value().name()/attr()`），移植心智成本最低。

### 决策 3：URL 抓取式工具（非 HTML 输入式）

| 备选 | 说明 | 结论 |
|------|------|------|
| **A. `web_structure(url)`，内部抓取** | 工具自己 fetch，LLM 一次调用拿结构 | ✅ 采纳 |
| B. `html_structure(html)`，LLM 传 HTML | LLM 必须先拿到 HTML——但 `web_fetch` 已截断/剥标签，拿不到原始 HTML；让 LLM 传整页 HTML 又回到「上下文爆炸」 | 放弃 |

与 `web_fetch` 一致：fetch + 转换在一个工具内原子完成，HTML 永不进入 LLM 上下文。

### 决策 4：Markdown 输出（非 JSON）

结构用 Markdown 表达，理由与对话结论一致：无引号/括号/逗号格式 token；LLM 对 Markdown 结构理解天然优于 JSON schema；缩进层级替代嵌套 key。

### 决策 5：独立工具，与 `web_fetch` 并存（不替换）

`web_fetch`（取正文，供「取证/读具体内容」）与 `web_structure`（取结构，供「写爬虫」）职责不同、都要保留：

- `web_fetch` → 纯文本正文（当前正则实现，仅作低需求「读页面」用）
- `web_structure` → 结构骨架（本方案新增）

不做「改造 web_fetch 输出结构」——两者语义与返回值完全不同，混在一个工具会污染 description 与 schema，也让 LLM 无法区分「我要读内容」和「我要看结构」。

### 决策 6：重复折叠算法——签名比对 + 连续分组

沿用 `structure.ts` 的核心思想，但把「签名 = tag + class + 直接子元素结构」的重复检测从 O(n²) 优化为 O(n)：

```
对每个节点的 children：
  1. 预计算每个 child 的 signature（一次性，Vec<String>）
  2. 扫描连续相同 signature 的区间，得 (start, count)
  3. count > 1 → 折叠为 sample = children[start]，标注 repeated = count
  4. 递归折叠内层
```

不依赖语义标签（`<ul>/<ol>`），能覆盖 `<div>` 堆出的卡片流、表格行、评论区、分页器等形态；保留 `count` 信息供 LLM 写批量/翻页逻辑。

---

## 三、TS → Rust 移植映射

### 3.1 数据结构映射

| TS (`structure.ts`) | Rust |
|---------------------|------|
| `interface SimpleNode` | `struct SimpleNode` |
| `tag: string` | `tag: String` |
| `id?: string` | `id: Option<String>` |
| `classes?: string[]` | `classes: Option<Vec<String>>` |
| （TS 无，Rust 新增）关键属性 | `attrs: Vec<(String, String)>`（href/src/name/type/value/data-* 等，值截断） |
| `textPreview?: string` | `text_preview: Option<String>` |
| `children: SimpleNode[]` | `children: Vec<SimpleNode>` |
| `repeated?: number` | `repeated: Option<usize>` |
| `cheerio.Cheerio`（元素） | `scraper::ElementRef` |
| `$el.prop("tagName")` | `el.value().name()` |
| `$el.attr("class")` | `el.value().attr("class")` |
| `$el.contents()`（直接子节点） | `el.children()`（`Node` 枚举，`ElementRef::wrap` 过滤出元素） |
| `node.type === "text"` | `Node::Text(t)` 分支 |

### 3.2 算法映射

TS `getSignature`：

```typescript
`${tagName}|${class}|${childTags.join(",")}`
```

Rust `signature` + `extract_attrs`：

```rust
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
/// 区分「同构列表项（应折叠）」与「不同字段（不应折叠）」：
/// - name / type：表单字段身份（`<input type=text name=q>` ≠ `<input type=password name=pass>`）
/// - role / aria-label：无障碍语义身份
/// - 不包含 href / src / value / data-*：这些是「每条数据值」，随列表项变化，纳入会破坏列表折叠
const IDENTITY_ATTRS: &[&str] = &["name", "type", "role", "aria-label"];

/// 属性值截断长度（字符）
const ATTR_VALUE_LEN: usize = 40;

fn signature(el: &ElementRef) -> String {
    let tag = el.value().name();
    let class = el.value().attr("class").unwrap_or("");
    let child_tags: Vec<&str> = el.children()
        .filter_map(ElementRef::wrap)          // 只取元素子节点
        .map(|c| c.value().name())
        .filter(|t| !IGNORED_TAGS.contains(t))
        .collect();
    // 字段身份属性（name/type/role/aria-label）决定兄弟是否同构
    let identity: Vec<String> = IDENTITY_ATTRS.iter()
        .filter_map(|a| el.value().attr(a).map(|v| format!("{a}={v}")))
        .collect();
    format!("{tag}|{class}|{}|{}", child_tags.join(","), identity.join("&"))
}

/// 提取节点关键属性（`SIGNIFICANT_ATTRS` 精确匹配 + `data-*` 前缀，值截断）
fn extract_attrs(el: &ElementRef) -> Vec<(String, String)> {
    // 遍历 el.value().attrs()：
    //   - 精确命中 SIGNIFICANT_ATTRS，或属性名以 "data-" 开头
    //   - 值经 truncate_chars(value, ATTR_VALUE_LEN)
    ...
}
```

TS `simplify` → Rust `simplify`（核心流程等价，签名预计算避免重复，`depth` 用于 `MAX_DEPTH` 截断）：

```rust
fn simplify(el: &ElementRef, depth: usize) -> Option<SimpleNode> {
    let tag = el.value().name();
    if IGNORED_TAGS.contains(&tag) {
        return None;
    }

    // 直接文本（只取直接子 Text 节点，等价 cheerio 的 contents()）
    let text = direct_text(el);
    let text_preview = truncate_chars(&text, TEXT_PREVIEW_LEN);

    let id = el.value().attr("id").map(str::to_string);
    let classes = el.value().attr("class")
        .map(|c| c.split_whitespace().map(str::to_string).collect());
    let attrs = extract_attrs(el);   // 关键属性（href/src/name/type/data-* 等）

    let mut node = SimpleNode {
        tag: tag.to_string(),
        id,
        classes,
        attrs,
        text_preview,
        children: Vec::new(),
        repeated: None,
    };

    // 深度截断：达到 MAX_DEPTH 后不再递归子节点
    if depth >= MAX_DEPTH {
        return Some(node);
    }

    let children: Vec<ElementRef> = el.children().filter_map(ElementRef::wrap).collect();
    let sigs: Vec<String> = children.iter().map(|c| signature(c)).collect();

    let mut i = 0;
    while i < children.len() {
        let mut j = i + 1;
        while j < children.len() && sigs[j] == sigs[i] {
            j += 1;
        }
        let count = j - i;
        if let Some(mut sample) = simplify(&children[i], depth + 1) {
            if count >= REPEAT_THRESHOLD {
                sample.repeated = Some(count);
            }
            node.children.push(sample);
        }
        i = j;
    }
    Some(node)
}
```

TS `toMarkdown` → Rust `render`：

```rust
fn render(node: &SimpleNode, depth: usize) -> String {
    let indent = "  ".repeat(depth);
    let mut line = format!("{}- `<{}", indent, node.tag);
    if let Some(id) = &node.id {
        line.push_str(&format!("#{id}"));
    }
    if let Some(classes) = &node.classes {
        if !classes.is_empty() {
            line.push_str(&format!(".{}", classes.join(".")));
        }
    }
    line.push('`');
    if !node.attrs.is_empty() {
        let attrs = node.attrs.iter()
            .map(|(k, v)| format!("{k}=\"{v}\""))
            .collect::<Vec<_>>()
            .join(" ");
        line.push_str(&format!(" {attrs}"));
    }
    if let Some(t) = &node.text_preview {
        line.push_str(&format!(" → _\"{t}\"_"));
    }
    if let Some(n) = node.repeated {
        line.push_str(&format!(" **(×{n}, 1 sample shown)**"));
    }
    line.push('\n');
    for child in &node.children {
        line.push_str(&render(child, depth + 1));
    }
    line
}
```

TS `htmlToStructureMarkdown` → Rust `html_to_structure`（纯函数，工具复用 + 单测入口）：

```rust
pub fn html_to_structure(html: &str) -> String {
    let doc = Html::parse_document(html);
    let Some(body) = Selector::parse("body")
        .ok()
        .and_then(|s| doc.select(&s).next())
    else {
        return "_Empty or unparseable page._\n".to_string();
    };

    match simplify(&body) {
        Some(root) => {
            let children = root.children.iter()
                .map(|c| render(c, 0))
                .collect::<String>();
            format!("# Page Structure\n\n{children}")
        }
        None => "_Empty or unparseable page._\n".to_string(),
    }
}
```

### 3.3 输出格式（含关键属性）

```markdown
# Page Structure

- `<header.site-header`
  - `<nav.main-nav`
    - `<a` href="/" → _"Home"_ **(×3, 1 sample shown)**
  - `<form.search-form`
    - `<input` type="text" name="q" placeholder="Search..."
    - `<button.search-btn` type="submit" → _"Search"_
- `<main.content`
  - `<h1` → _"Laptops"_
  - `<div.product-list`
    - `<div.product-card` data-id="1001" **(×24, 1 sample shown)**
      - `<a.product-title` href="/products/1001" → _"MacBook Air M3 13-inch"_
      - `<img.product-img` src="/img/1001.jpg" alt="MacBook Air M3"
      - `<span.price` data-price="8999" → _"¥8,999"_
      - `<span.rating` → _"4.8"_
      - `<button.btn-add` data-action="add-to-cart" → _"Add to cart"_
  - `<nav.pagination` aria-label="Pagination"
    - `<a.page-link` href="/laptops?page=1" → _"1"_ **(×3, 1 sample shown)**
    - `<a.page-link.next` href="/laptops?page=2" rel="next" → _"Next"_
```

原始 HTML 几万 token → 输出 ~250 token。关键属性（href/src/data-*/name/type 等）让 LLM 能写出 `href` 翻页、`data-id`/`data-price` 取值、`name`/`type` 表单填充的爬虫。

### 3.4 关键属性：为什么必须纳入（mock 验证）

用复杂页面反推可知，仅靠 `tag + class + 文本` 的结构会丢三样写爬虫必需的信息，均靠「关键属性」补齐：

| 缺口 | 爬虫需求 | 补法 |
|------|---------|------|
| `href` 不可见 | 翻页 / 详情页导航（需知道 `?page=N`、`/products/{id}` 模式） | `href` 纳入展示 |
| `data-*` 不可见 | 稳定取值（`data-id` / `data-price` / `data-testid`） | `data-*` 前缀纳入展示 |
| `name`/`type`/`value` 不可见 | 表单填充 / 下拉选项取值 | 纳入展示 + 参与折叠签名 |
| 折叠误判 | `<input type=text>` 与 `<input type=password>` 被误折叠成 `×2` | `name`/`type`/`role`/`aria-label` 纳入签名（身份属性） |

> 关键权衡：`href`/`src`/`data-*` 是「每条数据值」（随列表项变化），**只展示、不进签名**——若进签名，24 张商品卡会因 `data-id`/`href` 各不相同而无法折叠，回到上下文爆炸。`name`/`type`/`role`/`aria-label` 是「字段身份」，**进签名**——否则 `<input type=text name=q>` 与 `<input type=password name=pass>` 会被误折叠、丢失字段区分。

---

## 四、模块设计

### 4.1 目录结构

落位于内置工具目录，采用与 `script/` 相同的「子模块 + 多文件」组织（职责分离，便于单测纯函数）：

```
src/agent/tool/builtin/structure/
├── mod.rs          # WebStructureTool：Tool trait 实现（fetch + 参数校验 + 输出截断）
└── extractor.rs    # html_to_structure + SimpleNode + signature + simplify + render（纯函数核心）
```

- `mod.rs` 负责「抓取」与「工具协议」，`extractor.rs` 负责「结构提取」——纯函数可脱离网络单测。
- `register_builtin_tools` 中登记：`pub mod structure;` 并注册 `web_structure`。

### 4.2 关键常量（`extractor.rs`）

| 常量 | 值 | 说明 |
|------|-----|------|
| `TEXT_PREVIEW_LEN` | 25 字符 | 文本示例截断长度 |
| `ATTR_VALUE_LEN` | 40 字符 | 属性值截断长度（href/data-* 等） |
| `MAX_DEPTH` | 8 | 递归深度上限，防超深 DOM 撑大输出 |
| `IGNORED_TAGS` | 9 个 | script/style/meta/link/noscript/svg/iframe/video/canvas |
| `REPEAT_THRESHOLD` | 2 | `count >= 2` 即折叠 |
| `SIGNIFICANT_ATTRS` | 11 个 + `data-*` | 展示用关键属性（href/src/alt/name/type/value/placeholder/role/aria-label/rel/title） |
| `IDENTITY_ATTRS` | 4 个 | 折叠签名属性（name/type/role/aria-label） |

### 4.3 `WebStructureTool`（`mod.rs`）

```rust
pub struct WebStructureTool {
    client: reqwest::Client,   // 复用连接池，超时 30s
}

#[async_trait::async_trait]
impl Tool for WebStructureTool {
    fn name(&self) -> &str { "web_structure" }

    fn description(&self) -> &str {
        "抓取指定 URL 并返回其 DOM 结构摘要（Markdown 格式），供编写爬虫代码使用。\
         只返回标签层级、CSS 选择器、文本截断示例与重复结构折叠标注，不返回业务数据正文。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "目标网页 URL" }
            },
            "required": ["url"]
        })
    }

    fn read_only(&self) -> bool { true }  // 只读，可并行 batch 调度

    async fn call(&self, args, ctx) -> ToolResult {
        // 1. 校验 url（http/https）
        // 2. GET 抓取（超时 30s，体积上限 FETCH_MAX_BYTES = 5MB，超限报错）
        // 3. html_to_structure(&html)
        // 4. truncate_text(&structure, MAX_OUTPUT_BYTES = 10KB)
        // 5. ToolResult::ok(session_id, structure)
    }
}
```

---

## 五、集成点

### 5.1 `Cargo.toml`

新增依赖（复用既有 `reqwest`，不重复引入网络栈）：

```toml
# ── 工具 ──
scraper = "0.20"    # HTML DOM 解析（html5ever + selectors）
```

### 5.2 工具注册

在 `src/agent/tool/builtin/mod.rs` 中：

```rust
pub mod structure;                       // 结构提取工具（web_structure）
// ... register_builtin_tools 内：
registry.register(Arc::new(structure::WebStructureTool::new()));
```

注册清单新增一行：`web_structure | structure | ✓ | | |`（只读、非终止、无条件注册）。

### 5.3 与 `run_script` 的协同工作流（端到端）

`web_structure` 产出结构后，LLM 生成的爬虫在 Deno 沙箱内 **重新 fetch 目标页** 提取数据（`run_script` 已 `--allow-net`、内置 fetch + cheerio/linkedom）。一次任务存在「结构抓取（Rust）+ 数据抓取（Deno）」两次拉取，属静态页可接受的等价行为；动态/反爬页需注意两次抓取可能不一致（见 §八）。

---

## 六、配置与参数

| 参数 | 位置 | 默认值 | 调优建议 |
|------|------|--------|----------|
| 文本截断长度 `TEXT_PREVIEW_LEN` | 常量 | 25 字符 | 列表页 20-25；详情页可放 40（需调参时再提升为配置项） |
| 属性值截断 `ATTR_VALUE_LEN` | 常量 | 40 字符 | href/data-* 长值时收紧 |
| 最大深度 `MAX_DEPTH` | 常量 | 8 | 超深 DOM 收紧到 6 |
| 重复判定阈值 `REPEAT_THRESHOLD` | 常量 | 2 | 需 `>=3` 避免误判两行表单（暂不暴露） |
| 抓取体积上限 | 常量 | 5MB | 超限报错，不落盘 |
| 输出截断 | 复用 `truncate_text` | 10KB | 结构本身远小于此，仅作病态页兜底 |

> 一期全部用常量，schema 仅暴露 `url`，避免为「可能需要的调参」提前扩大工具面（coding-rule §8 反对过度设计）；确有调参需求时再逐项提升为工具参数或 `[agent]` 配置。

---

## 七、安全边界

| 维度 | 策略 |
|------|------|
| 协议 | 仅 `http(s)://`，其余拒绝 |
| 体积 | 响应体 > 5MB 直接报错，不解析 |
| 超时 | 30s（与 `web_fetch` 一致） |
| 输出 | 结构 Markdown 截断 10KB；原始 HTML 不进上下文、不落盘 |
| SSRF | 一期对齐 `web_fetch`（开放抓取）；风险因「只回传结构、不回传正文」而显著降低。后续可复用 `http_request` 的域名白名单模式收敛（作为演进项） |

> 与 `run_script` 的关系：`web_structure` 只做只读抓取，不执行任何用户代码；爬虫代码的安全边界仍由 `run_script` 的依赖白名单 + 静态校验 + Deno CLI flags 三道防线承担（本方案不改变、不绕过）。

---

## 八、明确不做（一期边界）

| 能力 | 不做理由 |
|------|---------|
| SPA / JS 渲染页（Playwright 预渲染） | 需要引入浏览器运行时，属二期；一期只处理服务端渲染 HTML |
| Shadow DOM 穿透 | 结构复杂度高，一期不覆盖 |
| 原始 HTML 落盘缓存（供爬虫复用，避免二次抓取） | 引入存储/生命周期管理；先验证双抓取等价性，再按需加 |
| 选择器稳定性评分（引导 LLM 选稳定选择器） | 演进方向，一期输出纯结构 |
| 操作序列（先滚动/点击再提取） | 属 `run_script` 侧能力，非结构工具职责 |
| 域名白名单收敛 | 复用 `http_request` 模式，作为独立演进项 |

---

## 九、实施路线建议（供 `/facai-plan` 拆分）

| 阶段 | 内容 | 验证标准 |
|------|------|---------|
| **阶段 1：纯函数核心** | `extractor.rs`：`scraper` 解析 + `simplify` + 重复折叠 + `render` | 单测覆盖商品列表页折叠、文本截断、忽略标签、深度限制、空页兜底 |
| **阶段 2：工具接入** | `mod.rs` 实现 `WebStructureTool`（fetch + 截断 + schema）+ 注册 + `Cargo.toml` | 单元测试验证 `web_structure(url)` 端到端返回结构 Markdown |
| **阶段 3：闭环验证** | CLI 内存模式跑通「`web_structure` → LLM 写爬虫 → `run_script` → `read_data` 抽样」全链路 | 一个商品列表页端到端产出结构化 JSON |

每阶段独立可交付、可回滚。

---

## 参考

- 对话记录：《opencode 有自带 web 联网搜索工具么？它是怎么做的？》（`/Users/rich/Downloads/讨论.md`）
- 架构文档：《LLM 驱动的结构化网页抓取架构设计》（`/Users/rich/Downloads/agent-web-scraping-architecture.md`）
- [scraper crate（html5ever + selectors）](https://docs.rs/scraper)
- 项目既有实现：`src/agent/tool/builtin/search.rs`（web_fetch）、`src/agent/tool/builtin/script/`（run_script Deno 沙箱）
