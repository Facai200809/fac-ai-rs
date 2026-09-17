//! web_structure 工具 + 结构提取纯函数
//!
//! HTML → 精简结构 Markdown：签名比对重复折叠 + 关键属性提取。只返回结构、不返回正文。
// selfcheck:ignore-unwrap
// 静态选择器/结构构造：Selector::parse("body") 为合法静态选择器，parse_document 恒生成 body，
// simplify 对非忽略标签恒返回 Some——均为结构性不变式，expect 为安全惯用法（运行期不可能失败）。

use scraper::{ElementRef, Html, Node, Selector};

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

use super::{fetch_html, new_client, SKIP_TAGS};

use serde_json::json;

/// 文本示例截断长度（字符数，非字节）
const TEXT_PREVIEW_LEN: usize = 25;

/// 属性值截断长度（字符）
const ATTR_VALUE_LEN: usize = 40;

/// 结构树最大递归深度（防超深 DOM 撑大输出）
const MAX_DEPTH: usize = 8;

/// 重复折叠阈值：连续相同签名的 sibling 数量 >= 该值即折叠
const REPEAT_THRESHOLD: usize = 2;

/// 展示用关键属性（定位 + 语义 + 值样本；`data-*` 前缀匹配，其余精确匹配）
const SIGNIFICANT_ATTRS: &[&str] = &[
    "href", "src", "alt", "name", "type", "value",
    "placeholder", "role", "aria-label", "rel", "title",
];

/// 结构签名属性（「字段身份」属性，参与重复折叠判定）
///
/// - name / type：表单字段身份
/// - role / aria-label：无障碍语义身份
/// - 不含 href / src / value / data-*：这些是「每条数据值」，纳入会破坏列表折叠
const IDENTITY_ATTRS: &[&str] = &["name", "type", "role", "aria-label"];

/// 简化后的 DOM 节点（结构骨架，非业务数据正文）
struct SimpleNode {
    /// 标签名（小写）
    tag: String,
    /// id 属性
    id: Option<String>,
    /// class 列表
    classes: Option<Vec<String>>,
    /// 关键属性（非 id/class；值已截断）
    attrs: Vec<(String, String)>,
    /// 直接文本预览（截断后，仅作字段含义示例）
    text_preview: Option<String>,
    /// 子节点
    children: Vec<SimpleNode>,
    /// 重复组的实际总数（None = 非重复组）
    repeated: Option<usize>,
}

/// 将 HTML 字符串转换为精简结构 Markdown（工具与测试共用入口）
///
/// 解析 `body` → 递归简化 → 渲染 body 的直接子节点为 Markdown 列表。
/// 空页返回 `# Page Structure` 头（无条目）。
pub(crate) fn html_to_structure(html: &str) -> String {
    let doc = Html::parse_document(html);
    let selector = Selector::parse("body").expect("body 为内置合法选择器");
    let body = doc.select(&selector).next().expect("parse_document 必含 body");
    let root = simplify(&body, 0).expect("body 非忽略标签，simplify 必返回 Some");

    let mut out = String::from("# Page Structure\n\n");
    for child in &root.children {
        out.push_str(&render(child, 0));
    }
    out
}

/// 计算节点签名：`tag|class|child_tags|identity_attrs(name/type/role/aria-label)`
///
/// identity_attrs 决定兄弟是否同构；href/src/value/data-* 不参与（否则列表无法折叠）。
fn signature(el: &ElementRef) -> String {
    let tag = el.value().name();
    let class = el.value().attr("class").unwrap_or("");
    let child_tags: Vec<&str> = el
        .children()
        .filter_map(ElementRef::wrap)
        .map(|c| c.value().name())
        .filter(|t| !SKIP_TAGS.contains(t))
        .collect();
    let identity: Vec<String> = IDENTITY_ATTRS
        .iter()
        .filter_map(|a| el.value().attr(a).map(|v| format!("{a}={v}")))
        .collect();
    format!("{tag}|{class}|{}|{}", child_tags.join(","), identity.join("&"))
}

/// 提取节点关键属性（`SIGNIFICANT_ATTRS` 精确匹配 + `data-*` 前缀，值截断）
fn extract_attrs(el: &ElementRef) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (name, value) in el.value().attrs() {
        let significant = SIGNIFICANT_ATTRS.contains(&name) || name.starts_with("data-");
        if !significant {
            continue;
        }
        if let Some(v) = truncate_chars(value, ATTR_VALUE_LEN) {
            out.push((name.to_string(), v));
        }
    }
    out
}

/// 递归简化节点（`depth` 用于 MAX_DEPTH 截断）
///
/// 忽略 SKIP_TAGS 节点；提取直接文本预览与关键属性；对 children 做签名连续分组折叠。
/// 返回 None 表示该节点被忽略。
fn simplify(el: &ElementRef, depth: usize) -> Option<SimpleNode> {
    let tag = el.value().name();
    if SKIP_TAGS.contains(&tag) {
        return None;
    }

    let text = direct_text(el);
    let text_preview = truncate_chars(&text, TEXT_PREVIEW_LEN);
    let id = el.value().attr("id").map(str::to_string);
    let classes = el
        .value()
        .attr("class")
        .map(|c| c.split_whitespace().map(str::to_string).collect());
    let attrs = extract_attrs(el);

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

/// 提取节点的直接文本（只取直接子 Text 节点，等价 cheerio 的 contents()）
fn direct_text(el: &ElementRef) -> String {
    let mut parts: Vec<String> = Vec::new();
    for child in el.children() {
        if let Node::Text(text) = child.value() {
            let s = text.text.trim();
            if !s.is_empty() {
                parts.push(s.to_string());
            }
        }
    }
    parts.join(" ")
}

/// 按字符数截断文本，超出加 `…`；空串返回 None
fn truncate_chars(s: &str, max_chars: usize) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= max_chars {
        return Some(trimmed.to_string());
    }
    let prefix: String = chars[..max_chars].iter().collect();
    Some(format!("{prefix}…"))
}

/// 将 SimpleNode 渲染为 Markdown 列表项（递归）
fn render(node: &SimpleNode, depth: usize) -> String {
    let indent = "  ".repeat(depth);
    let mut line = format!("{indent}- `<{}", node.tag);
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
        let attrs = node
            .attrs
            .iter()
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

/// Web 结构提取工具
///
/// 复用 reqwest 连接池；`read_only = true`（只读，可并行 batch 调度）。
pub struct WebStructureTool {
    /// HTTP 客户端（复用连接池）
    client: reqwest::Client,
}

impl WebStructureTool {
    /// 创建实例
    pub fn new() -> Self {
        Self {
            client: new_client(),
        }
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
         当 web_fetch 返回空内容或超限提示时，先用本工具查看页面结构、定位正文容器或数据字段，\
         再编写爬虫提取数据。只返回标签层级、CSS 选择器、关键属性（href/src/data-* 等）与重复结构折叠标注，\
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

        let (status, _, html) = match fetch_html(&self.client, url, &ctx.session_id).await {
            Ok(x) => x,
            Err(e) => return e,
        };

        let structure = html_to_structure(&html);
        // 超阈值不丢弃：全量落盘 .agents/tool-result-cache/ + read_file 续读指引（ADR-055）
        let spilled = crate::agent::tool::builtin::spill_truncate(
            "web_structure",
            &structure,
            &ctx.workspace,
            crate::agent::tool::builtin::TOOL_OUTPUT_SPILL_BYTES,
        );
        ToolResult::ok(
            &ctx.session_id,
            format!("HTTP {status}\n\n{}", spilled.text),
        )
    }
}
