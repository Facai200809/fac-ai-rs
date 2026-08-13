//! web_structure 结构提取纯函数测试
//!
//! 覆盖重复折叠、关键属性展示、表单字段不折叠、文本截断、忽略标签、深度限制、空页。

use crate::agent::tool::builtin::structure::extractor::html_to_structure;

/// 商品列表页 fixture（3 个同构 product-card，data-id/href 各不相同）
fn product_list_html() -> String {
    let cards = ["1001", "1002", "1003"]
        .map(|id| {
            format!(
                r#"<div class="product-card" data-id="{id}">
  <a class="product-title" href="/products/{id}">MacBook Air M3 {id}</a>
  <img class="product-img" src="/img/{id}.jpg" alt="product {id}">
  <span class="price" data-price="{id}">¥{id}</span>
  <span class="rating">4.8</span>
  <button class="btn-add" data-action="add-to-cart">Add to cart</button>
</div>"#
            )
        })
        .join("\n");
    format!(
        r#"<main class="content">
  <h1>Laptops</h1>
  <div class="product-list">
{cards}
  </div>
</main>"#
    )
}

/// 搜索表单 fixture（2 个不同 name/type 的 input + 1 个 button）
fn search_form_html() -> String {
    r#"<form class="login-form">
  <input type="text" name="username" placeholder="用户名">
  <input type="password" name="password" placeholder="密码">
  <button type="submit" class="submit-btn">登录</button>
</form>"#
        .to_string()
}

#[test]
fn 商品列表页折叠同构卡片并标注重复次数() {
    let out = html_to_structure(&product_list_html());
    assert!(out.contains("`<div.product-card"), "应包含 product-card 节点：\n{out}");
    assert!(
        out.contains("×3, 1 sample shown"),
        "同构卡片应折叠为 ×3：\n{out}"
    );
}

#[test]
fn 链接与图片输出关键属性() {
    let out = html_to_structure(&product_list_html());
    assert!(out.contains(r#"data-id="1001""#), "应展示 data-id：\n{out}");
    assert!(out.contains(r#"href="/products/1001""#), "应展示 href：\n{out}");
    assert!(out.contains(r#"src="/img/1001.jpg""#), "应展示 src：\n{out}");
    assert!(out.contains(r#"data-price="1001""#), "应展示 data-price：\n{out}");
}

#[test]
fn 不同字段的表单输入不折叠() {
    let out = html_to_structure(&search_form_html());
    assert!(out.contains(r#"name="username""#), "应含用户名输入：\n{out}");
    assert!(out.contains(r#"type="text""#), "应含文本类型：\n{out}");
    assert!(out.contains(r#"name="password""#), "应含密码输入：\n{out}");
    assert!(out.contains(r#"type="password""#), "应含密码类型：\n{out}");
    assert!(
        !out.contains("1 sample shown"),
        "不同字段的表单输入不应被折叠：\n{out}"
    );
}

#[test]
fn 文本预览截断到二十五字符() {
    let html = r#"<p class="desc">这是一个超过二十五个字符长度的描述文本用于验证截断行为是否生效</p>"#;
    let out = html_to_structure(html);
    assert!(out.contains("…"), "超长文本应被截断并带省略号：\n{out}");
}

#[test]
fn 忽略脚本样式等噪声标签() {
    let html = r#"<div class="content">
  <script>var x = 1;</script>
  <style>.a{color:red}</style>
  <svg><circle/></svg>
  <p>Hello</p>
</div>"#;
    let out = html_to_structure(html);
    assert!(!out.contains("`<script"), "script 应被忽略：\n{out}");
    assert!(!out.contains("`<style"), "style 应被忽略：\n{out}");
    assert!(!out.contains("`<svg"), "svg 应被忽略：\n{out}");
    assert!(out.contains("`<p"), "p 应保留：\n{out}");
}

#[test]
fn 超深嵌套在最大深度处停止递归() {
    // MAX_DEPTH = 8，构造 11 层嵌套，应只渲染 8 层
    let mut html = String::new();
    for _ in 0..11 {
        html.push_str("<div>");
    }
    for _ in 0..11 {
        html.push_str("</div>");
    }
    let out = html_to_structure(&html);
    assert_eq!(out.matches("`<div").count(), 8, "应只渲染 8 层：\n{out}");
}

#[test]
fn 空页返回结构头() {
    let out = html_to_structure("");
    assert_eq!(out, "# Page Structure\n\n");
}
