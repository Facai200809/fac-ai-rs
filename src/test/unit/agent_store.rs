//! `agent::store` 模块测试——ConversationContext 内部工具函数。
//!
//! 聚焦纯逻辑函数：`role_to_string` / `truncate_str` / `truncate_json`。
//! ConversationContext 的异步方法依赖 DB 连接，属于活体资源测试，不在本文件覆盖。

use crate::agent::store::{role_to_string, truncate_json, truncate_str};
use crate::shared::schema::chat::MessageRole;

// ── role_to_string ──

#[test]
fn role_to_string_四种角色映射正确() {
    assert_eq!(role_to_string(&MessageRole::System), "system");
    assert_eq!(role_to_string(&MessageRole::User), "user");
    assert_eq!(role_to_string(&MessageRole::Assistant), "assistant");
    assert_eq!(role_to_string(&MessageRole::Tool), "tool");
}

// ── truncate_str ──

#[test]
fn truncate_str_短于限制时原样返回() {
    assert_eq!(truncate_str("hello", 100), "hello");
}

#[test]
fn truncate_str_恰好等于限制时原样返回() {
    assert_eq!(truncate_str("hello", 5), "hello");
}

#[test]
fn truncate_str_超长时截断并追加标记() {
    let result = truncate_str("hello world", 5);
    assert_eq!(result, "hello...(truncated)");
}

#[test]
fn truncate_str_不在字符边界时回退到安全边界() {
    // "你好" 是 6 字节，每个汉字 3 字节
    // 在 4 字节处截断会落在汉字中间，需回退到 3 字节边界
    let result = truncate_str("你好世界", 4);
    assert_eq!(result, "你...(truncated)");
}

// ── truncate_json ──

#[test]
fn truncate_json_短于限制时原样返回() {
    let v = serde_json::json!({"key": "value"});
    let result = truncate_json(&v, 1024);
    assert_eq!(result, v);
}

#[test]
fn truncate_json_超长时转为截断字符串() {
    let v = serde_json::json!({"data": "a very long string".repeat(500)});
    let result = truncate_json(&v, 100);
    assert!(result.is_string());
    let s = result.as_str().unwrap();
    assert!(s.ends_with("...(truncated)"));
    assert!(s.len() <= 100 + "...(truncated)".len());
}
