//! `gateway::handler::endpoint` 模块单元测试。
//!
//! 聚焦两块纯逻辑：
//! - `deserialize_body`：根据 Content-Type 在 JSON / urlencoded 间分发
//! - `Req::path()`：HashMap 路径参数 → 结构体的提取

use std::collections::HashMap;

use axum::body::Bytes;
use serde::Deserialize;

use crate::gateway::handler::endpoint::{deserialize_body, Req};

// ── deserialize_body 测试 ──

/// 反序列化用的简单结构体
#[derive(Debug, Deserialize, PartialEq)]
struct TestBody {
    name: String,
    age: u32,
}

#[test]
fn deserialize_body_json格式正常解析() {
    let bytes = Bytes::from_static(br#"{"name":"alice","age":30}"#);
    let result: TestBody = deserialize_body(&bytes, Some("application/json")).unwrap();
    assert_eq!(result, TestBody { name: "alice".into(), age: 30 });
}

#[test]
fn deserialize_body_urlencoded格式正常解析() {
    let bytes = Bytes::from_static(b"name=bob&age=25");
    let result: TestBody =
        deserialize_body(&bytes, Some("application/x-www-form-urlencoded")).unwrap();
    assert_eq!(result, TestBody { name: "bob".into(), age: 25 });
}

#[test]
fn deserialize_body_无content_type时按json解析() {
    let bytes = Bytes::from_static(br#"{"name":"carol","age":40}"#);
    let result: TestBody = deserialize_body(&bytes, None).unwrap();
    assert_eq!(result, TestBody { name: "carol".into(), age: 40 });
}

#[test]
fn deserialize_body_json格式错误时返回错误() {
    let bytes = Bytes::from_static(b"{ invalid json");
    let result = deserialize_body::<TestBody>(&bytes, Some("application/json"));
    assert!(result.is_err());
}

// ── Req::path() 测试 ──

/// 路径参数提取用的结构体
#[derive(Debug, Deserialize, PartialEq)]
struct PathId {
    id: u64,
}

#[test]
fn req_path_单参数正常提取() {
    let mut params = HashMap::new();
    params.insert("id".into(), "42".into());
    let req = Req::<(), ()>::new_for_test(params, (), ());
    let extracted: PathId = req.path().unwrap();
    assert_eq!(extracted, PathId { id: 42 });
}

#[test]
fn req_path_多参数正常提取() {
    #[derive(Debug, Deserialize, PartialEq)]
    struct DoubleId {
        user_id: u64,
        msg_id: u64,
    }

    let mut params = HashMap::new();
    params.insert("user_id".into(), "10".into());
    params.insert("msg_id".into(), "20".into());
    let req = Req::<(), ()>::new_for_test(params, (), ());
    let extracted: DoubleId = req.path().unwrap();
    assert_eq!(extracted, DoubleId { user_id: 10, msg_id: 20 });
}

#[test]
fn req_path_类型不匹配时返回错误() {
    let mut params = HashMap::new();
    params.insert("id".into(), "not_a_number".into());
    let req = Req::<(), ()>::new_for_test(params, (), ());
    let result = req.path::<PathId>();
    assert!(result.is_err());
}
