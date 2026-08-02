//! `gateway::handler::namespace` 模块单元测试。
//!
//! 聚焦纯逻辑：
//! - `extract_path_params`：从路由字符串提取 `{xxx}` path 参数
//! - `is_nobody` / `is_noquery`：运行时类型判断

use crate::gateway::handler::endpoint::NoBody;
use crate::gateway::handler::namespace::{extract_path_params, is_nobody, is_noquery};

// ── extract_path_params 测试 ──

#[test]
fn 路径参数_单个参数提取() {
    let params = extract_path_params("/users/{id}");
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].name, "id");
}

#[test]
fn 路径参数_多个参数提取() {
    let params = extract_path_params("/users/{user_id}/messages/{msg_id}");
    assert_eq!(params.len(), 2);
    assert_eq!(params[0].name, "user_id");
    assert_eq!(params[1].name, "msg_id");
}

#[test]
fn 路径参数_无参数返回空列表() {
    let params = extract_path_params("/api/tenants");
    assert!(params.is_empty());
}

#[test]
fn 路径参数_连续花括号不产生空参数() {
    let params = extract_path_params("/api/{}");
    // 空参数名应被跳过
    assert!(params.is_empty());
}

#[test]
fn 路径参数_参数位于路径各位置均可提取() {
    let params = extract_path_params("/{tenant}/users/{user_id}/settings");
    assert_eq!(params.len(), 2);
    assert_eq!(params[0].name, "tenant");
    assert_eq!(params[1].name, "user_id");
}

// ── is_nobody / is_noquery 测试 ──

#[test]
fn is_nobody_对标记类型返回true() {
    assert!(is_nobody::<NoBody>());
}

#[test]
fn is_nobody_对其他类型返回false() {
    assert!(!is_nobody::<String>());
    assert!(!is_nobody::<i64>());
}

#[test]
fn is_noquery_对标记类型返回true() {
    assert!(is_noquery::<crate::gateway::handler::NoQuery>());
}

#[test]
fn is_noquery_对其他类型返回false() {
    assert!(!is_noquery::<String>());
    assert!(!is_noquery::<i64>());
}
