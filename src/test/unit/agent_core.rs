//! `agent` 核心数据结构（步骤 1）单元测试。
//!
//! 聚焦纯逻辑：
//! - `tool`：ContentBlock serde tag、ToolResult 构造、Tool trait 默认行为
//! - `message`：Message 各构造函数、ConversationHistory 管理

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::{
    ContentBlock, ConversationHistory, Message, MessageRole, ToolCall, ToolResult,
};
use serde_json::json;
use std::path::PathBuf;

// ── ContentBlock serde ────────────────────────────────────

#[test]
fn 文本内容块_序列化带type标签() {
    let block = ContentBlock::Text {
        text: "你好".into(),
    };
    let v: serde_json::Value = serde_json::to_value(&block).unwrap();
    assert_eq!(v["type"], "text");
    assert_eq!(v["text"], "你好");
}

#[test]
fn 工具调用内容块_序列化字段完整() {
    let block = ContentBlock::ToolUse {
        id: "call_1".into(),
        name: "get_weather".into(),
        input: json!({"city": "北京"}),
    };
    let v: serde_json::Value = serde_json::to_value(&block).unwrap();
    assert_eq!(v["type"], "tool_use");
    assert_eq!(v["id"], "call_1");
    assert_eq!(v["name"], "get_weather");
    assert_eq!(v["input"]["city"], "北京");
}

#[test]
fn 工具结果内容块_序列化字段完整() {
    let block = ContentBlock::ToolResult {
        tool_use_id: "call_1".into(),
        content: "28°C".into(),
        is_error: false,
    };
    let v: serde_json::Value = serde_json::to_value(&block).unwrap();
    assert_eq!(v["type"], "tool_result");
    assert_eq!(v["tool_use_id"], "call_1");
    assert_eq!(v["content"], "28°C");
    assert_eq!(v["is_error"], false);
}

#[test]
fn 内容块_序列化反序列化往返() {
    let block = ContentBlock::Text { text: "test".into() };
    let json_str = serde_json::to_string(&block).unwrap();
    let de: ContentBlock = serde_json::from_str(&json_str).unwrap();
    assert!(matches!(de, ContentBlock::Text { ref text } if text == "test"));
}

// ── ToolResult ────────────────────────────────────────────

#[test]
fn 工具结果_ok构造_is_error为false() {
    let r = ToolResult::ok("call_1", "成功");
    assert_eq!(r.tool_use_id, "call_1");
    assert_eq!(r.content, "成功");
    assert!(!r.is_error);
}

#[test]
fn 工具结果_error构造_is_error为true() {
    let r = ToolResult::error("call_1", "失败");
    assert_eq!(r.tool_use_id, "call_1");
    assert_eq!(r.content, "失败");
    assert!(r.is_error);
}

// ── MessageRole serde ─────────────────────────────────────

#[test]
fn 消息角色_序列化为小写() {
    assert_eq!(serde_json::to_value(MessageRole::User).unwrap(), "user");
    assert_eq!(
        serde_json::to_value(MessageRole::Assistant).unwrap(),
        "assistant"
    );
    assert_eq!(serde_json::to_value(MessageRole::System).unwrap(), "system");
    assert_eq!(serde_json::to_value(MessageRole::Tool).unwrap(), "tool");
}

#[test]
fn 消息角色_反序列化往返() {
    let role: MessageRole = serde_json::from_str("\"tool\"").unwrap();
    assert!(matches!(role, MessageRole::Tool));
}

// ── Message 构造函数 ──────────────────────────────────────

#[test]
fn 用户消息_角色正确且含单个文本块() {
    let msg = Message::user("你好");
    assert!(matches!(msg.role, MessageRole::User));
    assert_eq!(msg.content.len(), 1);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::Text { text } if text == "你好"
    ));
}

#[test]
fn 系统消息_角色正确() {
    let msg = Message::system("你是助手");
    assert!(matches!(msg.role, MessageRole::System));
    assert_eq!(msg.content.len(), 1);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::Text { text } if text == "你是助手"
    ));
}

#[test]
fn 助手文本消息_角色正确() {
    let msg = Message::assistant_text("回答");
    assert!(matches!(msg.role, MessageRole::Assistant));
    assert_eq!(msg.content.len(), 1);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::Text { text } if text == "回答"
    ));
}

#[test]
fn 助手工具调用消息_转换调用列表为工具使用块() {
    let calls = vec![
        ToolCall {
            id: "call_1".into(),
            name: "get_weather".into(),
            args: json!({"city": "北京"}),
        },
        ToolCall {
            id: "call_2".into(),
            name: "get_time".into(),
            args: json!({}),
        },
    ];
    let msg = Message::assistant_tool_use(calls);
    assert!(matches!(msg.role, MessageRole::Assistant));
    assert_eq!(msg.content.len(), 2);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::ToolUse { id, name, .. } if id == "call_1" && name == "get_weather"
    ));
    assert!(matches!(
        &msg.content[1],
        ContentBlock::ToolUse { id, name, .. } if id == "call_2" && name == "get_time"
    ));
}

#[test]
fn 工具结果消息_从成功结果构造() {
    let result = ToolResult::ok("call_1", "28°C");
    let msg = Message::tool_result(&result);
    assert!(matches!(msg.role, MessageRole::Tool));
    assert_eq!(msg.content.len(), 1);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::ToolResult { tool_use_id, content, is_error }
            if tool_use_id == "call_1" && content == "28°C" && !*is_error
    ));
}

#[test]
fn 工具结果消息_错误结果保留is_error() {
    let result = ToolResult::error("call_1", "失败");
    let msg = Message::tool_result(&result);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::ToolResult { is_error, .. } if *is_error
    ));
}

// ── ConversationHistory ───────────────────────────────────

#[test]
fn 对话历史_default为空() {
    let history = ConversationHistory::default();
    assert!(history.messages.is_empty());
}

#[test]
fn 对话历史_new含system消息() {
    let history = ConversationHistory::new("你是助手");
    assert_eq!(history.messages.len(), 1);
    assert!(matches!(history.messages[0].role, MessageRole::System));
}

#[test]
fn 对话历史_append追加单条() {
    let mut history = ConversationHistory::new("你是助手");
    history.append(Message::user("问题"));
    assert_eq!(history.messages.len(), 2);
    assert!(matches!(history.messages[1].role, MessageRole::User));
}

#[test]
fn 对话历史_extend批量追加() {
    let mut history = ConversationHistory::new("你是助手");
    history.extend([
        Message::user("问题1"),
        Message::assistant_text("回答1"),
        Message::user("问题2"),
    ]);
    assert_eq!(history.messages.len(), 4);
}

// ── Tool trait（mock 工具验证默认行为与执行）────────────────

/// mock 只读工具——覆盖 read_only 为 true
struct EchoTool;

#[async_trait::async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }
    fn description(&self) -> &str {
        "回显输入"
    }
    fn schema(&self) -> serde_json::Value {
        json!({"type": "object"})
    }
    fn read_only(&self) -> bool {
        true
    }
    async fn call(&self, args: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::ok("call_mock", args.to_string())
    }
}

/// mock 有状态工具——不覆盖 read_only，验证默认 false
struct WriteTool;

#[async_trait::async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }
    fn description(&self) -> &str {
        "写入数据"
    }
    fn schema(&self) -> serde_json::Value {
        json!({"type": "object"})
    }
    async fn call(&self, _args: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::ok("call_mock", "written")
    }
}

fn mock_ctx() -> ToolContext {
    ToolContext {
        session_id: "s1".into(),
        conversation_id: Some(1),
        tenant_id: 1,
        user_id: 1,
        workspace: PathBuf::from("/tmp/ws"),
        batch: 0,
        turn: 1,
        skills: None,
    }
}

#[tokio::test]
async fn 只读工具_read_only覆盖默认值为true() {
    let tool = EchoTool;
    assert!(tool.read_only(), "EchoTool 应覆盖 read_only 为 true");
}

#[tokio::test]
async fn 有状态工具_read_only默认为false() {
    let tool = WriteTool;
    assert!(
        !tool.read_only(),
        "未覆盖 read_only 时应默认 false（安全默认）"
    );
}

#[tokio::test]
async fn 工具call返回成功结果() {
    let tool = EchoTool;
    let ctx = mock_ctx();
    let result = tool.call(json!({"msg": "hi"}), &ctx).await;
    assert_eq!(result.tool_use_id, "call_mock");
    assert!(!result.is_error);
    assert!(result.content.contains("hi"));
}

// ════════════════════════════════════════════════════════════════
// ADR-028：Artifact 块序列化 + 推理上下文过滤
// ════════════════════════════════════════════════════════════════

#[test]
fn 产物内容块_序列化tag为artifact() {
    let block = ContentBlock::Artifact {
        path: "data.json".into(),
        suffix: "json".into(),
        size: "1B".into(),
    };
    let v: serde_json::Value = serde_json::to_value(&block).unwrap();
    assert_eq!(v["type"], "artifact");
    assert_eq!(v["path"], "data.json");
    assert_eq!(v["suffix"], "json");
    assert_eq!(v["size"], "1B");

    // round-trip：反序列化回 Artifact
    let de: ContentBlock = serde_json::from_value(v).unwrap();
    assert!(matches!(
        de,
        ContentBlock::Artifact { path, suffix, size }
            if path == "data.json" && suffix == "json" && size == "1B"
    ));
}

#[test]
fn 产物内容块_旧数据仅path可反序列化() {
    // 兼容性：ADR-028 初版 artifact 块只有 path，新增 suffix/size 后旧数据反序列化不应失败
    let old = serde_json::json!({ "type": "artifact", "path": "data.json" });
    let de: ContentBlock = serde_json::from_value(old).unwrap();
    assert!(matches!(
        de,
        ContentBlock::Artifact { path, suffix, size }
            if path == "data.json" && suffix.is_empty() && size.is_empty()
    ));
}

#[test]
fn 助手产物消息构造器_角色与内容正确() {
    let msg = Message::assistant_artifact("data.json", "json", "1B");
    assert!(matches!(msg.role, MessageRole::Assistant));
    assert!(matches!(
        &msg.content[..],
        [ContentBlock::Artifact { path, suffix, size }]
            if path == "data.json" && suffix == "json" && size == "1B"
    ));
    assert!(msg.batch.is_none() && msg.turn.is_none(), "构造器初始无坐标");
}

#[test]
fn 推理上下文_convert_blocks_to_parts跳过Artifact块() {
    let blocks = vec![
        ContentBlock::Text { text: "你好".into() },
        ContentBlock::Artifact {
            path: "data.json".into(),
            suffix: "json".into(),
            size: "1B".into(),
        },
        ContentBlock::ToolUse {
            id: "call_1".into(),
            name: "echo".into(),
            input: json!({}),
        },
    ];
    let parts = crate::agent::provider::core::convert_blocks_to_parts(&blocks);
    // Artifact 不产生任何 part；Text / ToolUse 保留
    assert_eq!(parts.len(), 2, "Artifact 块应被过滤");
    assert!(matches!(parts[0], genai::chat::ContentPart::Text(_)));
    assert!(matches!(parts[1], genai::chat::ContentPart::ToolCall(_)));
}

#[test]
fn 纯artifact消息_convert_history_to_genai整条跳过() {
    // history = [system, user(text), assistant([Artifact])]
    let history = ConversationHistory {
        messages: vec![
            Message::system("你是助手"),
            Message::user("请写文件"),
            Message::assistant_artifact("data.json", "json", "1B"),
        ],
    };
    let req = crate::agent::provider::core::convert_history_to_genai(&history, &[]);
    // 纯 Artifact assistant 消息整条跳过——不产生 content: [] 的 assistant 消息
    assert_eq!(req.messages.len(), 1, "应只剩 user 消息");
    let msg = &req.messages[0];
    assert_eq!(msg.role, genai::chat::ChatRole::User, "剩余消息应为 user");
}
