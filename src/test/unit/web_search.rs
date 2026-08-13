//! `web_search` 工具 SearXNG 结果解析纯函数（format_search_results）单元测试。

use crate::agent::tool::builtin::web::search::format_search_results;

#[test]
fn format_search_results正常结果输出markdown() {
    let body = r#"{
        "query": "kubernetes",
        "results": [
            {"title": "Kubernetes历史", "url": "https://example.com/a", "content": "摘要A"},
            {"title": "容器编排演进", "url": "https://example.com/b", "content": "摘要B"}
        ]
    }"#;
    let out = format_search_results(body, 10).unwrap();
    assert!(out.contains("[Kubernetes历史](https://example.com/a)"));
    assert!(out.contains("[容器编排演进](https://example.com/b)"));
    assert!(out.contains("摘要A"));
    assert!(out.contains("摘要B"));
}

#[test]
fn format_search_results空results返回空列表提示() {
    let body = r#"{"query": "x", "results": []}"#;
    let out = format_search_results(body, 10).unwrap();
    assert!(out.contains("无搜索结果"));
}

#[test]
fn format_search_results非法json返回错误() {
    assert!(format_search_results("not-json", 10).is_err());
}

#[test]
fn format_search_results缺少results字段返回错误() {
    assert!(format_search_results(r#"{"query": "x"}"#, 10).is_err());
}

#[test]
fn format_search_results超limit截断条数() {
    let body = r#"{
        "results": [
            {"title": "1", "url": "https://a", "content": ""},
            {"title": "2", "url": "https://b", "content": ""},
            {"title": "3", "url": "https://c", "content": ""}
        ]
    }"#;
    let out = format_search_results(body, 2).unwrap();
    assert!(out.contains("https://a"));
    assert!(out.contains("https://b"));
    assert!(!out.contains("https://c"), "limit=2 不应包含第 3 条：{out}");
}

#[test]
fn format_search_results标题为空回退用url() {
    let body = r#"{
        "results": [
            {"title": "", "url": "https://example.com/only-url", "content": "摘要"}
        ]
    }"#;
    let out = format_search_results(body, 10).unwrap();
    assert!(
        out.contains("[https://example.com/only-url](https://example.com/only-url)"),
        "标题为空时应用 url 作为链接文本：{out}"
    );
}
