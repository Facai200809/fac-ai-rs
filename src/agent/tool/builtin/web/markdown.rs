//! HTML → Markdown 格式压缩（不裁剪、不折叠）
//!
//! 复用 scraper 解析，把常用 HTML 标签映射为 Markdown，完整保留正文与结构。
//! 优先渲染正文容器（article/main），减少导航/页脚噪声。

use scraper::{ElementRef, Html, Node, Selector};

use super::SKIP_TAGS;

/// 将 HTML 字符串转换为 Markdown（工具与测试共用入口）
///
/// 完整保留正文与结构，不做文本截断与重复折叠。
pub(crate) fn html_to_markdown(html: &str) -> String {
    let doc = Html::parse_document(html);
    // 优先正文容器（article/main），减少导航/页脚噪声；无则回退 body
    let root = Selector::parse("article, main")
        .ok()
        .and_then(|sel| doc.select(&sel).next())
        .or_else(|| {
            Selector::parse("body")
                .ok()
                .and_then(|sel| doc.select(&sel).next())
        });
    let Some(root) = root else {
        return String::new();
    };

    let mut out = String::new();
    render_children(&root, &mut out);
    normalize(&out)
}

/// 块级渲染：遍历子节点（元素 → render_node，文本 → 追加）
fn render_children(el: &ElementRef, out: &mut String) {
    for child in el.children() {
        if let Some(cel) = ElementRef::wrap(child) {
            render_node(&cel, out);
        } else if let Node::Text(t) = child.value() {
            push_text(t.text.trim(), out);
        }
    }
}

/// 渲染单个元素（按标签分发）
fn render_node(el: &ElementRef, out: &mut String) {
    let tag = el.value().name();
    if SKIP_TAGS.contains(&tag) {
        return;
    }

    match tag {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = tag.as_bytes()[1] - b'0';
            out.push_str(&format!("\n\n{} ", "#".repeat(level as usize)));
            render_inline(el, out);
            out.push_str("\n\n");
        }
        "p" => {
            out.push_str("\n\n");
            render_inline(el, out);
            out.push_str("\n\n");
        }
        "br" => out.push('\n'),
        "a" => {
            let mut text = String::new();
            render_inline(el, &mut text);
            match el.value().attr("href") {
                Some(href) => out.push_str(&format!("[{text}]({href})")),
                None => out.push_str(&text),
            }
        }
        "img" => {
            let alt = el.value().attr("alt").unwrap_or("");
            let src = el.value().attr("src").unwrap_or("");
            out.push_str(&format!("![{alt}]({src})"));
        }
        "strong" | "b" => {
            out.push_str("**");
            render_inline(el, out);
            out.push_str("**");
        }
        "em" | "i" => {
            out.push('*');
            render_inline(el, out);
            out.push('*');
        }
        "code" => {
            out.push('`');
            render_inline(el, out);
            out.push('`');
        }
        "pre" => {
            // 用 el.text() 保留原始换行（collect_text 会压成空格，破坏代码块格式）
            let text: String = el.text().collect();
            out.push_str(&format!("\n\n```\n{}\n```\n\n", text.trim()));
        }
        "ul" | "ol" => render_list(el, tag == "ol", out),
        "li" => render_inline(el, out),
        "blockquote" => {
            let mut inner = String::new();
            render_children(el, &mut inner);
            for line in inner.trim().lines() {
                out.push_str(&format!("> {line}\n"));
            }
            out.push('\n');
        }
        "table" => render_table(el, out),
        "div" | "section" | "article" | "header" | "footer" | "nav" | "main" | "aside"
        | "form" | "figure" => {
            out.push_str("\n\n");
            render_children(el, out);
            out.push_str("\n\n");
        }
        // 行内容器 / 未知标签 → 递归子节点
        _ => render_children(el, out),
    }
}

/// 行内渲染：只处理行内标签与文本，不插入段落空行
fn render_inline(el: &ElementRef, out: &mut String) {
    for child in el.children() {
        if let Some(cel) = ElementRef::wrap(child) {
            let tag = cel.value().name();
            if SKIP_TAGS.contains(&tag) {
                continue;
            }
            match tag {
                "a" | "strong" | "b" | "em" | "i" | "code" | "img" | "span" | "label" => {
                    render_node(&cel, out);
                }
                "br" => out.push('\n'),
                // 块级元素出现在行内上下文：降级为递归行内（罕见）
                _ => render_inline(&cel, out),
            }
        } else if let Node::Text(t) = child.value() {
            push_text(t.text.trim(), out);
        }
    }
}

/// 收集元素全部后代文本（用于代码块/列表项/表格单元格的纯文本提取）
fn collect_text(el: &ElementRef) -> String {
    let mut s = String::new();
    collect_text_rec(el, &mut s);
    s.trim().to_string()
}

fn collect_text_rec(el: &ElementRef, s: &mut String) {
    for child in el.children() {
        if let Some(cel) = ElementRef::wrap(child) {
            collect_text_rec(&cel, s);
        } else if let Node::Text(t) = child.value() {
            let ts = t.text.trim();
            if !ts.is_empty() {
                if !s.is_empty() && !s.ends_with(' ') {
                    s.push(' ');
                }
                s.push_str(ts);
            }
        }
    }
}

/// 追加文本（压缩连续空白为单空格，保留首尾各一个空格标记）
fn push_text(text: &str, out: &mut String) {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return;
    }
    let has_leading = text.chars().next().map(|c| c.is_whitespace()).unwrap_or(false);
    let has_trailing = text.chars().last().map(|c| c.is_whitespace()).unwrap_or(false);

    if has_leading && !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
        out.push(' ');
    }
    out.push_str(&collapsed);
    if has_trailing {
        out.push(' ');
    }
}

/// 渲染列表（ul 无序 / ol 有序）
fn render_list(el: &ElementRef, ordered: bool, out: &mut String) {
    out.push_str("\n\n");
    let mut idx = 1;
    for child in el.children() {
        if let Some(li) = ElementRef::wrap(child) {
            if li.value().name() == "li" {
                let mut text = String::new();
                render_inline(&li, &mut text);
                if ordered {
                    out.push_str(&format!("{idx}. {text}\n"));
                    idx += 1;
                } else {
                    out.push_str(&format!("- {text}\n"));
                }
            }
        }
    }
    out.push('\n');
}

/// 渲染表格（GFM：表头 + 分隔行 + 数据行）
fn render_table(el: &ElementRef, out: &mut String) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    collect_rows(el, &mut rows);

    if rows.is_empty() {
        return;
    }

    out.push_str("\n\n");
    let header = &rows[0];
    out.push_str(&format!("| {} |\n", header.join(" | ")));
    out.push_str(&format!(
        "| {} |\n",
        header.iter().map(|_| "---").collect::<Vec<_>>().join(" | ")
    ));
    for row in rows.iter().skip(1) {
        out.push_str(&format!("| {} |\n", row.join(" | ")));
    }
    out.push('\n');
}

/// 递归收集表格行（兼容 html5ever 自动插入的 tbody/thead/tfoot）
fn collect_rows(el: &ElementRef, rows: &mut Vec<Vec<String>>) {
    for child in el.children() {
        if let Some(cel) = ElementRef::wrap(child) {
            if cel.value().name() == "tr" {
                let cells: Vec<String> = cel
                    .children()
                    .filter_map(ElementRef::wrap)
                    .filter(|c| {
                        let n = c.value().name();
                        n == "th" || n == "td"
                    })
                    .map(|c| collect_text(&c))
                    .collect();
                rows.push(cells);
            } else {
                collect_rows(&cel, rows);
            }
        }
    }
}

/// 归一化：连续空行压成一个，去首尾空白
fn normalize(s: &str) -> String {
    let mut out = String::new();
    let mut blank = 0usize;
    for line in s.lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
            out.push('\n');
        } else {
            blank = 0;
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
    out.trim().to_string()
}
