//! SSE Bridge 终态检测测试——is_terminal 对各类 AG-UI 事件 JSON 的判断。
//!
//! 测试重点：
//! - RUN_FINISHED 为终态
//! - RUN_ERROR 为终态
//! - TEXT_MESSAGE_CONTENT / RUN_STARTED / TOOL_CALL_START 等非终态

use crate::gateway::service::sse::is_terminal;

#[test]
fn 终态检测_run_finished() {
    let payload = r#"{"type":"RUN_FINISHED","threadId":"42","runId":"run_abc","outcome":{"type":"success"}}"#;
    assert!(is_terminal(payload));
}

#[test]
fn 终态检测_run_error() {
    let payload = r#"{"type":"RUN_ERROR","message":"boom"}"#;
    assert!(is_terminal(payload));
}

#[test]
fn 终态检测_非终态事件() {
    let payload = r#"{"type":"TEXT_MESSAGE_CONTENT","messageId":"m1","delta":"hello"}"#;
    assert!(!is_terminal(payload));
}

#[test]
fn 终态检测_run_started_非终态() {
    let payload = r#"{"type":"RUN_STARTED","threadId":"42","runId":"run_abc"}"#;
    assert!(!is_terminal(payload));
}

#[test]
fn 终态检测_tool_call_非终态() {
    let payload = r#"{"type":"TOOL_CALL_START","toolCallId":"t1","toolCallName":"web_search"}"#;
    assert!(!is_terminal(payload));
}
