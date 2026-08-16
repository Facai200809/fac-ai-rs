//! JSON 增量字段提取器测试——json_extractor.rs。
//!
//! 测试重点：
//! - 完整 JSON 提取字段值
//! - 截断 JSON 中已完整字段可提取、不完整字段返回 None
//! - 转义字符（\" \\ \n \t \uXXXX）
//! - 中文内容（UTF-8 多字节）
//! - try_parse_full 完整 / 非法 JSON

// 旧产物机制（ADR-013）行为回归保护——被测类型已被 ADR-028 标记废弃，测试豁免编译告警
#![allow(deprecated)]


use crate::agent::provider::json_extractor::JsonFieldExtractor;

#[test]
fn 完整json_提取字符串字段() {
    let buffer = r#"{"type":"class-plan","filename":"攻略.html"}"#;
    assert_eq!(
        JsonFieldExtractor::extract_string(buffer, "type"),
        Some("class-plan".into())
    );
    assert_eq!(
        JsonFieldExtractor::extract_string(buffer, "filename"),
        Some("攻略.html".into())
    );
}

#[test]
fn 截断json_已有字段可提取() {
    let buffer = r#"{"type":"class-plan","file"#;
    assert_eq!(
        JsonFieldExtractor::extract_string(buffer, "type"),
        Some("class-plan".into())
    );
}

#[test]
fn 截断json_字段值未闭合返回none() {
    let buffer = r#"{"type":"cla"#;
    assert_eq!(JsonFieldExtractor::extract_string(buffer, "type"), None);
}

#[test]
fn 字段不存在返回none() {
    let buffer = r#"{"filename":"x"}"#;
    assert_eq!(JsonFieldExtractor::extract_string(buffer, "type"), None);
}

#[test]
fn 转义字符正确解码() {
    // JSON 字符串值 a"b\c
    let buffer = r#"{"type":"a\"b\\c"}"#;
    assert_eq!(
        JsonFieldExtractor::extract_string(buffer, "type"),
        Some("a\"b\\c".into())
    );
}

#[test]
fn 转义换行符解码() {
    let buffer = r#"{"content":"line1\nline2"}"#;
    assert_eq!(
        JsonFieldExtractor::extract_string(buffer, "content"),
        Some("line1\nline2".into())
    );
}

#[test]
fn unicode转义解码() {
    let buffer = r#"{"type":"\u4e2d\u6587"}"#;
    assert_eq!(
        JsonFieldExtractor::extract_string(buffer, "type"),
        Some("中文".into())
    );
}

#[test]
fn 中文内容提取() {
    let buffer = r#"{"content":"攻略内容测试"}"#;
    assert_eq!(
        JsonFieldExtractor::extract_string(buffer, "content"),
        Some("攻略内容测试".into())
    );
}

#[test]
fn 空buffer返回none() {
    assert_eq!(JsonFieldExtractor::extract_string("", "type"), None);
}

#[test]
fn 字段名后有空格也能提取() {
    let buffer = r#"{"type": "class-plan"}"#;
    assert_eq!(
        JsonFieldExtractor::extract_string(buffer, "type"),
        Some("class-plan".into())
    );
}

#[test]
fn 非字符串值返回none() {
    let buffer = r#"{"count": 42}"#;
    // 非字符串值（数字）不支持提取
    assert_eq!(JsonFieldExtractor::extract_string(buffer, "count"), None);
}

#[test]
fn try_parse_full_完整json() {
    let buffer = r#"{"a":1,"b":"x"}"#;
    let val = JsonFieldExtractor::try_parse_full(buffer);
    assert!(val.is_some());
    let val = val.unwrap();
    assert_eq!(val["a"], 1);
    assert_eq!(val["b"], "x");
}

#[test]
fn try_parse_full_非法json返回none() {
    let buffer = "{broken";
    assert!(JsonFieldExtractor::try_parse_full(buffer).is_none());
}

#[test]
fn try_parse_full_截断json返回none() {
    let buffer = r#"{"type":"class"#;
    assert!(JsonFieldExtractor::try_parse_full(buffer).is_none());
}

// ── extract_partial_string（流式增量提取） ──

#[test]
fn 部分提取_字段值未闭合也返回已有内容() {
    // content 字段尚未闭合——这是流式输出的典型场景
    let buffer = r#"{"type":"class-plan","content":"<html><body>Hello"#;
    let result = JsonFieldExtractor::extract_partial_string(buffer, "content");
    assert_eq!(result, Some("<html><body>Hello".into()));
}

#[test]
fn 部分提取_字段值已闭合返回完整内容() {
    let buffer = r#"{"content":"complete"}"#;
    let result = JsonFieldExtractor::extract_partial_string(buffer, "content");
    assert_eq!(result, Some("complete".into()));
}

#[test]
fn 部分提取_字段未出现返回none() {
    let buffer = r#"{"type":"x"}"#;
    assert_eq!(
        JsonFieldExtractor::extract_partial_string(buffer, "content"),
        None
    );
}

#[test]
fn 部分提取_增量内容随buffer增长() {
    // 模拟 delta 累积过程
    let b1 = r#"{"content":"<html"#;
    assert_eq!(
        JsonFieldExtractor::extract_partial_string(b1, "content"),
        Some("<html".into())
    );

    let b2 = r#"{"content":"<html><body>Hello"#;
    assert_eq!(
        JsonFieldExtractor::extract_partial_string(b2, "content"),
        Some("<html><body>Hello".into())
    );

    let b3 = r#"{"content":"<html><body>Hello World</body></html>"}"#;
    assert_eq!(
        JsonFieldExtractor::extract_partial_string(b3, "content"),
        Some("<html><body>Hello World</body></html>".into())
    );
}

#[test]
fn 部分提取_中文内容未闭合() {
    let buffer = r#"{"content":"攻略内容正在生成"#;
    assert_eq!(
        JsonFieldExtractor::extract_partial_string(buffer, "content"),
        Some("攻略内容正在生成".into())
    );
}

// ── 字段名子串防护 ──

#[test]
fn 字段名是另一个字段的子串时不误匹配() {
    // "type" 是 "content_type" 的子串
    // 不应匹配到 content_type 字段内部的 type
    let buffer = r#"{"content_type":"report","type":"class-plan"}"#;
    assert_eq!(
        JsonFieldExtractor::extract_string(buffer, "type"),
        Some("class-plan".into()),
        "应匹配到独立字段 type，而非 content_type 内的子串"
    );
}

#[test]
fn 字段名子串_部分提取也不误匹配() {
    let buffer = r#"{"content_type":"report","content":"<html>"#;
    assert_eq!(
        JsonFieldExtractor::extract_partial_string(buffer, "content"),
        Some("<html>".into()),
        "应匹配到独立字段 content，而非 content_type"
    );
}

#[test]
fn 第一个字段就能匹配() {
    // 字段位于 JSON 开头（前导字符为 {）
    let buffer = r#"{"type":"class-plan","filename":"x.html"}"#;
    assert_eq!(
        JsonFieldExtractor::extract_string(buffer, "type"),
        Some("class-plan".into())
    );
}
