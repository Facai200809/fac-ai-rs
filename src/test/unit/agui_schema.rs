//! AG-UI wire 类型测试——序列化 / 反序列化 / 信封包装。
//!
//! 测试重点：
//! - `#[serde(tag = "type")]` + SCREAMING_SNAKE_CASE：事件 type 为官方协议值
//! - camelCase 字段映射（messageId / toolCallId / threadId / runId 等）
//! - `AguiEnvelope` flatten 生效：type 与扩展字段在同一顶层
//! - `skip_serializing_if`：可选字段为 None 时不出现
//! - 反序列化 round-trip 与序列化形状一致

use crate::shared::schema::agui::{
    subscription_ready_raw, AguiEnvelope, AguiEvent, AguiOutcome, RunAgentInput,
    SUBSCRIPTION_READY_EVENT_TYPE,
};
use crate::shared::schema::chat::ContentBlock;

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

// ── 订阅就绪事件（ADR-026）──

#[test]
fn 就绪事件_序列化为raw且内层type正确() {
    // subscription_ready_raw(42) 序列化后：
    //   json["type"] == "RAW"
    //   json["event"]["type"] == "subscription-ready"（SUBSCRIPTION_READY_EVENT_TYPE）
    //   json["event"]["conversationId"] == "42"（string，ADR-015 一致性）
    //   json["source"] == "gateway"
    let ready = subscription_ready_raw(42.into());
    let json = serde_json::to_value(&ready).unwrap();
    assert_eq!(json["type"], "RAW");
    assert_eq!(json["event"]["type"], SUBSCRIPTION_READY_EVENT_TYPE);
    assert_eq!(json["event"]["conversationId"], "42");
    assert_eq!(json["source"], "gateway");
}

#[test]
fn 就绪事件_不携带sequence扩展字段() {
    // 序列化结果不含 "sequence" / "sessionId" / "turn" 键
    // （就绪事件为订阅首事件，不编排序键，见计划步骤 01 设计要点 5）
    let ready = subscription_ready_raw(42.into());
    let json = serde_json::to_value(&ready).unwrap();
    assert!(json.get("sequence").is_none());
    assert!(json.get("sessionId").is_none());
    assert!(json.get("turn").is_none());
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

// ── RunAgentInput 输入契约测试 ──

#[test]
fn 输入契约_最简run请求反序列化() {
    let json = serde_json::json!({
        "threadId": "42",
        "messages": [{"role": "user", "content": "你好"}]
    });
    let input: RunAgentInput = serde_json::from_value(json).unwrap();
    assert_eq!(input.thread_id, "42");
    assert!(input.run_id.is_none());
    assert!(input.resume.is_none());
    assert_eq!(input.messages.len(), 1);
    assert_eq!(input.messages[0].role, "user");
    // 旧纯字符串格式 → 包装为单个 Text 块（ADR-053 向后兼容）
    assert_eq!(input.messages[0].content.len(), 1);
    assert!(matches!(input.messages[0].content[0], ContentBlock::Text { .. }));
    let ContentBlock::Text { text } = &input.messages[0].content[0] else {
        unreachable!()
    };
    assert_eq!(text, "你好");
}

#[test]
fn 输入契约_完整字段反序列化() {
    let json = serde_json::json!({
        "threadId": "42",
        "runId": "run_abc",
        "parentRunId": "run_parent",
        "state": {"key": "value"},
        "messages": [{"role": "user", "content": "测试"}],
        "tools": [{"name": "frontend_tool"}],
        "context": [{"type": "page"}],
        "forwardedProps": {"theme": "dark"}
    });
    let input: RunAgentInput = serde_json::from_value(json).unwrap();
    assert_eq!(input.thread_id, "42");
    assert_eq!(input.run_id.as_deref(), Some("run_abc"));
    assert_eq!(input.parent_run_id.as_deref(), Some("run_parent"));
    assert!(input.state.is_some());
    assert!(input.tools.is_some());
    assert!(input.context.is_some());
    assert!(input.forwarded_props.is_some());
}

#[test]
fn 输入契约_resume场景反序列化() {
    let json = serde_json::json!({
        "threadId": "42",
        "messages": [],
        "resume": [{
            "interruptId": "tool_use_xxx",
            "status": "resolved",
            "payload": "用户回复内容"
        }]
    });
    let input: RunAgentInput = serde_json::from_value(json).unwrap();
    assert!(input.resume.is_some());
    let resume = input.resume.unwrap();
    assert_eq!(resume.len(), 1);
    assert_eq!(resume[0].interrupt_id, "tool_use_xxx");
    assert_eq!(resume[0].status, "resolved");
    assert_eq!(resume[0].payload, Some(serde_json::json!("用户回复内容")));
}

#[test]
fn 输入契约_缺thread_id报错() {
    let json = serde_json::json!({
        "messages": [{"role": "user", "content": "缺threadId"}]
    });
    let result: Result<RunAgentInput, _> = serde_json::from_value(json);
    assert!(result.is_err());
}

#[test]
fn 输入契约_缺messages报错() {
    let json = serde_json::json!({
        "threadId": "42"
    });
    let result: Result<RunAgentInput, _> = serde_json::from_value(json);
    assert!(result.is_err());
}

#[test]
fn 输入契约_消息content可空() {
    let json = serde_json::json!({
        "threadId": "42",
        "messages": [{"role": "assistant"}]
    });
    let input: RunAgentInput = serde_json::from_value(json).unwrap();
    assert_eq!(input.messages[0].role, "assistant");
    // content 缺省 → 空 Vec（适配 Role 消息只带 toolCalls 场景）
    assert!(input.messages[0].content.is_empty());
}

#[test]
fn 输入契约_content为纯字符串兼容() {
    let json = serde_json::json!({
        "threadId": "42",
        "messages": [{"role": "user", "content": "纯文本旧格式"}]
    });
    let input: RunAgentInput = serde_json::from_value(json).unwrap();
    let ContentBlock::Text { text } = &input.messages[0].content[0] else {
        unreachable!()
    };
    assert_eq!(text, "纯文本旧格式");
}

#[test]
fn 输入契约_content为空字符串为空块() {
    let json = serde_json::json!({
        "threadId": "42",
        "messages": [{"role": "user", "content": ""}]
    });
    let input: RunAgentInput = serde_json::from_value(json).unwrap();
    assert!(input.messages[0].content.is_empty());
}

#[test]
fn 输入契约_content块数组支持text与file() {
    // ADR-053：新格式 —— content 为块数组，含 text 与 file 块
    let json = serde_json::json!({
        "threadId": "42",
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": "帮我看看这个文件"},
                {"type": "file", "path": "uploads/report.md"}
            ]
        }]
    });
    let input: RunAgentInput = serde_json::from_value(json).unwrap();
    let blocks = &input.messages[0].content;
    assert_eq!(blocks.len(), 2);
    assert!(matches!(blocks[0], ContentBlock::Text { .. }));
    assert!(matches!(blocks[1], ContentBlock::File { .. }));
    let ContentBlock::File { path } = &blocks[1] else {
        unreachable!()
    };
    assert_eq!(path, "uploads/report.md");
}

#[test]
fn 输入契约_从末条user消息提取文本() {
    use crate::shared::schema::agui::AguiMessage;
    let messages = vec![
        AguiMessage { role: "user".into(), content: vec![ContentBlock::Text { text: "第一轮".into() }] },
        AguiMessage { role: "assistant".into(), content: vec![ContentBlock::Text { text: "回答".into() }] },
        AguiMessage { role: "user".into(), content: vec![ContentBlock::Text { text: "第二轮".into() }] },
    ];
    // 逆序查找逻辑（extract_input_text 在 chat handler 中是私有函数，这里验证定位）
    let text = messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .map(|m| {
            m.content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        });
    assert_eq!(text.as_deref(), Some("第二轮"));
}

#[test]
fn 输入契约_无user消息时返回none() {
    use crate::shared::schema::agui::AguiMessage;
    let messages = vec![
        AguiMessage { role: "assistant".into(), content: vec![ContentBlock::Text { text: "回答".into() }] },
    ];
    let text = messages.iter().rev().find(|m| m.role == "user");
    assert!(text.is_none());
}

#[test]
fn 输入契约_resume存在判定job_type() {
    // 验证 resume 字段存在性判定逻辑
    let json_with_resume = serde_json::json!({
        "threadId": "42",
        "messages": [],
        "resume": [{"interruptId": "x", "status": "resolved"}]
    });
    let input: RunAgentInput = serde_json::from_value(json_with_resume).unwrap();
    let job_type = if input.resume.is_some() { "resume" } else { "run" };
    assert_eq!(job_type, "resume");

    let json_without_resume = serde_json::json!({
        "threadId": "42",
        "messages": [{"role": "user", "content": "hi"}]
    });
    let input2: RunAgentInput = serde_json::from_value(json_without_resume).unwrap();
    let job_type2 = if input2.resume.is_some() { "resume" } else { "run" };
    assert_eq!(job_type2, "run");
}
