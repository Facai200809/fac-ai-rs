//! AG-UI wire 类型测试——序列化 / 反序列化 / 信封包装。
//!
//! 测试重点：
//! - `#[serde(tag = "type")]` + SCREAMING_SNAKE_CASE：事件 type 为官方协议值
//! - camelCase 字段映射（messageId / toolCallId / threadId / runId 等）
//! - `AguiEnvelope` flatten 生效：type 与扩展字段在同一顶层
//! - `skip_serializing_if`：可选字段为 None 时不出现
//! - 反序列化 round-trip 与序列化形状一致

use crate::shared::schema::agui::{AguiEnvelope, AguiEvent, AguiOutcome};

// ── 事件 type 与字段命名验证 ──

#[test]
fn 运行开始_序列化为run_started且字段camelCase() {
    let event = AguiEvent::RunStarted {
        thread_id: "123".into(),
        run_id: "run_9f2c".into(),
        parent_run_id: Some("run_1a8e".into()),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "RUN_STARTED");
    assert_eq!(json["threadId"], "123");
    assert_eq!(json["runId"], "run_9f2c");
    assert_eq!(json["parentRunId"], "run_1a8e");
}

#[test]
fn 运行开始_首轮无血缘时parent_run_id不出现() {
    let event = AguiEvent::RunStarted {
        thread_id: "123".into(),
        run_id: "run_9f2c".into(),
        parent_run_id: None,
    };

    let json = serde_json::to_value(&event).unwrap();
    assert!(json.get("parentRunId").is_none());
}

#[test]
fn 文本开始_序列化为text_message_start() {
    let event = AguiEvent::TextMessageStart {
        message_id: "m1".into(),
        role: "assistant".into(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "TEXT_MESSAGE_START");
    assert_eq!(json["messageId"], "m1");
    assert_eq!(json["role"], "assistant");
}

#[test]
fn 文本增量_序列化为text_message_content() {
    let event = AguiEvent::TextMessageContent {
        message_id: "m1".into(),
        delta: "你好".into(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "TEXT_MESSAGE_CONTENT");
    assert_eq!(json["delta"], "你好");
}

#[test]
fn 文本结束_序列化为text_message_end() {
    let event = AguiEvent::TextMessageEnd {
        message_id: "m1".into(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "TEXT_MESSAGE_END");
    assert_eq!(json["messageId"], "m1");
}

#[test]
fn 推理开始_序列化为reasoning_message_start且role为reasoning() {
    let event = AguiEvent::ReasoningMessageStart {
        message_id: "r1".into(),
        role: "reasoning".into(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "REASONING_MESSAGE_START");
    assert_eq!(json["role"], "reasoning");
}

#[test]
fn 推理增量_序列化为reasoning_message_content() {
    let event = AguiEvent::ReasoningMessageContent {
        message_id: "r1".into(),
        delta: "用户想要……".into(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "REASONING_MESSAGE_CONTENT");
    assert_eq!(json["delta"], "用户想要……");
}

#[test]
fn 推理结束_序列化为reasoning_message_end() {
    let event = AguiEvent::ReasoningMessageEnd {
        message_id: "r1".into(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "REASONING_MESSAGE_END");
}

#[test]
fn 工具开始_序列化为tool_call_start且字段camelCase() {
    let event = AguiEvent::ToolCallStart {
        tool_call_id: "call_01J".into(),
        tool_call_name: "search_web".into(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "TOOL_CALL_START");
    assert_eq!(json["toolCallId"], "call_01J");
    assert_eq!(json["toolCallName"], "search_web");
}

#[test]
fn 工具参数_序列化为tool_call_args且delta原样() {
    let event = AguiEvent::ToolCallArgs {
        tool_call_id: "call_01J".into(),
        delta: "{\"query\":\"北".into(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "TOOL_CALL_ARGS");
    assert_eq!(json["delta"], "{\"query\":\"北");
}

#[test]
fn 工具结束_序列化为tool_call_end() {
    let event = AguiEvent::ToolCallEnd {
        tool_call_id: "call_01J".into(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "TOOL_CALL_END");
    assert_eq!(json["toolCallId"], "call_01J");
}

#[test]
fn 运行结束_序列化为run_finished且outcome为success() {
    let event = AguiEvent::RunFinished {
        thread_id: "123".into(),
        run_id: "run_9f2c".into(),
        outcome: AguiOutcome::Success,
        stop_reason: Some("tool_use".into()),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "RUN_FINISHED");
    assert_eq!(json["threadId"], "123");
    assert_eq!(json["runId"], "run_9f2c");
    assert_eq!(json["outcome"], serde_json::json!({ "type": "success" }));
    assert_eq!(json["stopReason"], "tool_use");
}

#[test]
fn 运行结束_无stop_reason时不出现该字段() {
    let event = AguiEvent::RunFinished {
        thread_id: "123".into(),
        run_id: "run_9f2c".into(),
        outcome: AguiOutcome::Success,
        stop_reason: None,
    };

    let json = serde_json::to_value(&event).unwrap();
    assert!(json.get("stopReason").is_none());
    assert_eq!(json["outcome"], serde_json::json!({ "type": "success" }));
}

#[test]
fn 运行错误_序列化为run_error且无thread_id_run_id() {
    let event = AguiEvent::RunError {
        message: "provider timeout".into(),
        code: None,
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "RUN_ERROR");
    assert_eq!(json["message"], "provider timeout");
    assert!(json.get("threadId").is_none());
    assert!(json.get("runId").is_none());
    assert!(json.get("code").is_none());
}

// ── AguiEnvelope 信封测试 ──

#[test]
fn 信封_flatten后type与扩展字段在同一顶层() {
    let envelope = AguiEnvelope {
        event: AguiEvent::TextMessageContent {
            message_id: "m1".into(),
            delta: "你好".into(),
        },
        sequence: 2,
        session_id: Some("uuid-xxx".into()),
        turn: Some(0),
    };

    let json = serde_json::to_value(&envelope).unwrap();
    assert_eq!(json["type"], "TEXT_MESSAGE_CONTENT");
    assert_eq!(json["messageId"], "m1");
    assert_eq!(json["sequence"], 2);
    assert_eq!(json["sessionId"], "uuid-xxx");
    assert_eq!(json["turn"], 0);
}

#[test]
fn 信封_可选扩展字段为none时不出现() {
    let envelope = AguiEnvelope {
        event: AguiEvent::TextMessageEnd {
            message_id: "m1".into(),
        },
        sequence: 3,
        session_id: None,
        turn: None,
    };

    let json = serde_json::to_value(&envelope).unwrap();
    assert!(json.get("sessionId").is_none());
    assert!(json.get("turn").is_none());
    assert_eq!(json["sequence"], 3);
}

#[test]
fn 信封_json示例与设计文档一致() {
    // 对应设计文档 §3.2 的 RUN_STARTED 示例
    let envelope = AguiEnvelope {
        event: AguiEvent::RunStarted {
            thread_id: "123".into(),
            run_id: "run_9f2c".into(),
            parent_run_id: Some("run_1a8e".into()),
        },
        sequence: 0,
        session_id: Some("uuid-xxx".into()),
        turn: Some(0),
    };

    let json = serde_json::to_value(&envelope).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "type": "RUN_STARTED",
            "threadId": "123",
            "runId": "run_9f2c",
            "parentRunId": "run_1a8e",
            "sequence": 0,
            "sessionId": "uuid-xxx",
            "turn": 0,
        })
    );
}

#[test]
fn 信封_反序列化round_trip保持一致() {
    let envelope = AguiEnvelope {
        event: AguiEvent::RunFinished {
            thread_id: "123".into(),
            run_id: "run_9f2c".into(),
            outcome: AguiOutcome::Success,
            stop_reason: Some("tool_use".into()),
        },
        sequence: 42,
        session_id: Some("uuid-xxx".into()),
        turn: Some(1),
    };

    let json = serde_json::to_string(&envelope).unwrap();
    let decoded: AguiEnvelope = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.event, envelope.event);
    assert_eq!(decoded.sequence, envelope.sequence);
    assert_eq!(decoded.session_id, envelope.session_id);
    assert_eq!(decoded.turn, envelope.turn);
}

#[test]
fn 信封_run_error_round_trip() {
    let envelope = AguiEnvelope {
        event: AguiEvent::RunError {
            message: "provider timeout".into(),
            code: None,
        },
        sequence: 43,
        session_id: None,
        turn: None,
    };

    let json = serde_json::to_string(&envelope).unwrap();
    let decoded: AguiEnvelope = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.event, envelope.event);
}
