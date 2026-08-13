//! html_to_markdown HTML → Markdown 纯函数测试
//!
//! 覆盖标题/段落、链接/图片、强调/行内代码、列表、代码块/表格、忽略标签、不折叠、不截断。

use crate::agent::tool::builtin::web::markdown::html_to_markdown;

#[test]
fn 标题与段落转换为markdown() {
    let out = html_to_markdown("<h1>标题</h1><p>正文内容</p>");
    assert!(out.contains("# 标题"), "应输出一级标题：\n{out}");
    assert!(out.contains("正文内容"), "应输出段落正文：\n{out}");
}

#[test]
fn 链接与图片保留属性() {
    let out = html_to_markdown(r#"<a href="/x">链接</a><img src="/i.png" alt="图">"#);
    assert!(out.contains("[链接](/x)"), "应输出 markdown 链接：\n{out}");
    assert!(out.contains("![图](/i.png)"), "应输出 markdown 图片：\n{out}");
}

#[test]
fn 强调与行内代码转换() {
    let out = html_to_markdown("<strong>粗</strong><em>斜</em><code>x</code>");
    assert!(out.contains("**粗**"), "应输出加粗：\n{out}");
    assert!(out.contains("*斜*"), "应输出斜体：\n{out}");
    assert!(out.contains("`x`"), "应输出行内代码：\n{out}");
}

#[test]
fn 列表有序无序转换() {
    let out = html_to_markdown("<ul><li>甲</li><li>乙</li></ul><ol><li>一</li><li>二</li></ol>");
    assert!(out.contains("- 甲"), "应输出无序列表项：\n{out}");
    assert!(out.contains("- 乙"), "应输出无序列表项：\n{out}");
    assert!(out.contains("1. 一"), "应输出有序列表项：\n{out}");
    assert!(out.contains("2. 二"), "应输出有序列表项：\n{out}");
}

#[test]
fn 代码块与表格转换() {
    let code = html_to_markdown("<pre><code>let x = 1;</code></pre>");
    assert!(code.contains("```"), "应输出代码块围栏：\n{code}");
    assert!(code.contains("let x = 1;"), "应保留代码内容：\n{code}");

    let multi = html_to_markdown("<pre>line1\nline2</pre>");
    assert!(multi.contains("line1\nline2"), "多行代码应保留换行：\n{multi}");

    let table = html_to_markdown(
        "<table><tr><th>名</th><th>值</th></tr><tr><td>a</td><td>1</td></tr></table>",
    );
    assert!(table.contains("| 名 | 值 |"), "应输出表头：\n{table}");
    assert!(table.contains("| --- | --- |"), "应输出分隔行：\n{table}");
    assert!(table.contains("| a | 1 |"), "应输出数据行：\n{table}");
}

#[test]
fn 忽略脚本样式等噪声() {
    let out = html_to_markdown("<div><script>var x=1;</script><style>.a{color:red}</style><p>Hello</p></div>");
    assert!(out.contains("Hello"), "应保留正文：\n{out}");
    assert!(!out.contains("var x"), "script 内容应被忽略：\n{out}");
    assert!(!out.contains("color:red"), "style 内容应被忽略：\n{out}");
}

#[test]
fn 不折叠重复结构() {
    let out = html_to_markdown(
        r#"<div class="card">A</div><div class="card">B</div><div class="card">C</div>"#,
    );
    assert!(out.contains('A'), "应保留第一项：\n{out}");
    assert!(out.contains('B'), "应保留第二项：\n{out}");
    assert!(out.contains('C'), "应保留第三项：\n{out}");
    assert!(!out.contains("1 sample shown"), "不应折叠重复结构：\n{out}");
}

#[test]
fn 文本不截断() {
    let long = "这是一个超过二十五个字符长度的描述文本用于验证截断行为是否生效";
    let out = html_to_markdown(&format!("<p>{long}</p>"));
    assert!(out.contains(long), "长文本应完整保留：\n{out}");
    assert!(!out.contains('…'), "不应出现截断省略号：\n{out}");
}

#[test]
fn 优先提取article正文容器() {
    let html = r#"<body>
        <nav>导航噪声</nav>
        <article><h1>正文标题</h1><p>正文内容</p></article>
        <footer>页脚噪声</footer>
    </body>"#;
    let out = html_to_markdown(html);
    assert!(out.contains("正文标题"), "应提取 article 内正文：\n{out}");
    assert!(out.contains("正文内容"), "应提取 article 内正文：\n{out}");
    assert!(!out.contains("导航噪声"), "应忽略 article 外的导航：\n{out}");
    assert!(!out.contains("页脚噪声"), "应忽略 article 外的页脚：\n{out}");
}
