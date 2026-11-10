//! AI 交互可观测日志条目单元测试（ADR-062）
//!
//! 覆盖 `InteractionLogEntry` 各构造器的 role / entry_type / content jsonb 形状
//! （不触库——落库形状由迁移与 Entity 保证，此处守门调用方契约）。

use crate::agent::store::InteractionLogEntry;
use crate::shared::schema::chat::MessageRole;

#[test]
fn system_prompt_entry_shape() {
    let e = InteractionLogEntry::system_prompt("你是 FacAI 助手");
    assert_eq!(e.role, "system");
    assert_eq!(e.entry_type, "system_prompt");
    assert_eq!(e.content, serde_json::json!("你是 FacAI 助手"));
    assert_eq!(e.model_name, None);
}

#[test]
fn request_messages_entry_coords() {
    let coords = vec![
        (MessageRole::User, Some(1), Some(0)),
        (MessageRole::Assistant, Some(1), Some(1)),
        (MessageRole::Tool, Some(1), Some(1)),
        // 未关联坐标的消息（如旧数据）记 null，不丢条目
        (MessageRole::User, None, None),
    ];
    let e = InteractionLogEntry::request_messages(&coords);
    assert_eq!(e.role, "user");
    assert_eq!(e.entry_type, "request_messages");
    assert_eq!(
        e.content,
        serde_json::json!([
            { "role": "user", "batch": 1, "turn": 0 },
            { "role": "assistant", "batch": 1, "turn": 1 },
            { "role": "tool", "batch": 1, "turn": 1 },
            { "role": "user", "batch": null, "turn": null },
        ])
    );
    assert_eq!(e.model_name, None);
}

#[test]
fn reasoning_and_text_entries() {
    let r = InteractionLogEntry::reasoning("思考中", "deepseek-chat");
    assert_eq!(r.role, "assistant");
    assert_eq!(r.entry_type, "reasoning");
    assert_eq!(r.content, serde_json::json!("思考中"));
    assert_eq!(r.model_name.as_deref(), Some("deepseek-chat"));

    let t = InteractionLogEntry::text("正文", "deepseek-chat");
    assert_eq!(t.entry_type, "text");
    assert_eq!(t.content, serde_json::json!("正文"));
    assert_eq!(t.model_name.as_deref(), Some("deepseek-chat"));
}

#[test]
fn tool_call_and_result_entry_shapes() {
    let c = InteractionLogEntry::tool_call(
        "call-1",
        "read_file",
        &serde_json::json!({ "path": "/tmp/a.txt" }),
        "deepseek-chat",
    );
    assert_eq!(c.role, "assistant");
    assert_eq!(c.entry_type, "tool_call");
    assert_eq!(
        c.content,
        serde_json::json!({
            "id": "call-1",
            "name": "read_file",
            "args": { "path": "/tmp/a.txt" },
        })
    );
    assert_eq!(c.model_name.as_deref(), Some("deepseek-chat"));

    let r = InteractionLogEntry::tool_result("call-1", "文件内容", false);
    assert_eq!(r.role, "tool");
    assert_eq!(r.entry_type, "tool_result");
    assert_eq!(
        r.content,
        serde_json::json!({
            "tool_use_id": "call-1",
            "content": "文件内容",
            "is_error": false,
        })
    );
    assert_eq!(r.model_name, None);

    let err = InteractionLogEntry::tool_result("call-2", "boom", true);
    assert_eq!(err.content["is_error"], serde_json::json!(true));
}

#[test]
fn error_entry_shape() {
    let e = InteractionLogEntry::error("连接超时");
    assert_eq!(e.role, "assistant");
    assert_eq!(e.entry_type, "error");
    assert_eq!(e.content, serde_json::json!({ "error": "连接超时" }));
    assert_eq!(e.model_name, None);
}
