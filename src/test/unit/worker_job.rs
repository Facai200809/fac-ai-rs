//! Worker job 操作测试——resume payload 解析纯函数。

use crate::agent::{ResumeAction, ResumeMode};
use crate::worker::job::parse_resume_payload;

#[test]
fn resume_payload_解析_resolved() {
    let payload = serde_json::json!([
        {"interruptId": "call_001", "status": "resolved", "payload": "用户回答"}
    ]);
    let decisions = parse_resume_payload(&payload).unwrap();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].tool_use_id, "call_001");
    assert_eq!(decisions[0].action, ResumeAction::Resume);
    assert_eq!(decisions[0].mode, ResumeMode::UseResult);
    assert_eq!(decisions[0].value, Some(serde_json::json!("用户回答")));
}

#[test]
fn resume_payload_解析_cancelled() {
    let payload = serde_json::json!([
        {"interruptId": "call_002", "status": "cancelled"}
    ]);
    let decisions = parse_resume_payload(&payload).unwrap();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].tool_use_id, "call_002");
    assert_eq!(decisions[0].action, ResumeAction::Cancel);
    assert_eq!(decisions[0].value, None);
}

#[test]
fn resume_payload_解析多条() {
    let payload = serde_json::json!([
        {"interruptId": "call_a", "status": "resolved", "payload": "答案A"},
        {"interruptId": "call_b", "status": "cancelled"}
    ]);
    let decisions = parse_resume_payload(&payload).unwrap();
    assert_eq!(decisions.len(), 2);
    assert_eq!(decisions[0].tool_use_id, "call_a");
    assert_eq!(decisions[0].action, ResumeAction::Resume);
    assert_eq!(decisions[1].tool_use_id, "call_b");
    assert_eq!(decisions[1].action, ResumeAction::Cancel);
}

#[test]
fn resume_payload_未知status默认resume() {
    let payload = serde_json::json!([
        {"interruptId": "call_x", "status": "weird_status"}
    ]);
    let decisions = parse_resume_payload(&payload).unwrap();
    assert_eq!(decisions[0].action, ResumeAction::Resume);
}

#[test]
fn resume_payload_空数组() {
    let payload = serde_json::json!([]);
    let decisions = parse_resume_payload(&payload).unwrap();
    assert!(decisions.is_empty());
}

#[test]
fn resume_payload_非法json报错() {
    let payload = serde_json::json!("not_an_array");
    assert!(parse_resume_payload(&payload).is_err());
}

#[test]
fn resume_payload_缺少必填字段报错() {
    // 缺少 interrupt_id（必填字段）
    let payload = serde_json::json!([
        {"status": "resolved"}
    ]);
    assert!(parse_resume_payload(&payload).is_err());
}
