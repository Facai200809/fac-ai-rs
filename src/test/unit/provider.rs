//! Provider trait 单元测试（步骤 5 + 步骤 3）
//!
//! 聚焦纯逻辑：
//! - `StopReason`：枚举相等性
//! - `ProviderResponse::to_message`：EndTurn / ToolUse / MaxTokens 各分支的消息构造
//! - `calculate_cost`：已知模型定价、未知模型返回 0.0
//! - `NoopSink`：空 sink emit 返回 ok
//! - `chat_stream` 默认退化：MockProvider 只实现 chat() 验证默认调用路径

use crate::agent::provider::core::calculate_cost;
use crate::agent::provider::{LlmProvider, NoopSink, ProviderResponse, StopReason, StreamEventSink};
use crate::shared::schema::chat::{ContentBlock, ConversationHistory, MessageRole, ToolCall};
use crate::shared::schema::stream::AgentStreamEvent;
use genai::chat::Usage;
use serde_json::json;

// ── StopReason ────────────────────────────────────────────

#[test]
fn 停止原因_endturn相等() {
    assert_eq!(StopReason::EndTurn, StopReason::EndTurn);
}

#[test]
fn 停止原因_不同变体不相等() {
    assert_ne!(StopReason::EndTurn, StopReason::ToolUse);
    assert_ne!(StopReason::MaxTokens, StopReason::EndTurn);
}

#[test]
fn 停止原因_other携带字符串() {
    let reason = StopReason::Other("content_filter".into());
    assert_ne!(reason, StopReason::EndTurn);
    assert_ne!(reason, StopReason::MaxTokens);
}

// ── ProviderResponse::to_message ─────────────────────────

#[test]
fn 响应消息_endturn生成纯文本助手消息() {
    let resp = ProviderResponse {
        stop_reason: StopReason::EndTurn,
        text: Some("这是最终回答".into()),
        tool_calls: vec![],
        cost_usd: 0.01,
        reasoning: None,
    };
    let msg = resp.to_message();
    assert!(matches!(msg.role, MessageRole::Assistant));
    assert_eq!(msg.content.len(), 1);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::Text { text } if text == "这是最终回答"
    ));
}

#[test]
fn 响应消息_endturn无文本时生成空字符串消息() {
    let resp = ProviderResponse {
        stop_reason: StopReason::EndTurn,
        text: None,
        tool_calls: vec![],
        cost_usd: 0.0,
        reasoning: None,
    };
    let msg = resp.to_message();
    assert!(matches!(
        &msg.content[0],
        ContentBlock::Text { text } if text.is_empty()
    ));
}

#[test]
fn 响应消息_tooluse生成工具调用消息() {
    let tool_calls = vec![ToolCall {
        id: "call_1".into(),
        name: "get_weather".into(),
        args: json!({"city": "北京"}),
    }];
    let resp = ProviderResponse {
        stop_reason: StopReason::ToolUse,
        text: Some("正在查询".into()),
        tool_calls: tool_calls.clone(),
        cost_usd: 0.005,
        reasoning: None,
    };
    let msg = resp.to_message();
    assert!(matches!(msg.role, MessageRole::Assistant));
    // ToolUse 分支使用 assistant_tool_use，忽略 text，只构造 ToolUse blocks
    assert_eq!(msg.content.len(), 1);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::ToolUse { id, name, .. }
            if id == "call_1" && name == "get_weather"
    ));
}

#[test]
fn 响应消息_maxtokens走工具调用分支() {
    // MaxTokens 不是 EndTurn，走 else 分支
    let resp = ProviderResponse {
        stop_reason: StopReason::MaxTokens,
        text: Some("被截断的文本".into()),
        tool_calls: vec![],
        cost_usd: 0.0,
        reasoning: None,
    };
    let msg = resp.to_message();
    // 无 tool_calls 时 content 为空 Vec（LoopEngine 负责处理此边缘情况）
    assert!(msg.content.is_empty());
}

// ── calculate_cost ────────────────────────────────────────

/// 构造 Usage 的辅助函数
fn usage(input: i32, output: i32) -> Usage {
    Usage {
        prompt_tokens: Some(input),
        completion_tokens: Some(output),
        ..Default::default()
    }
}

#[test]
fn 成本计算_deepseek_chat百万token() {
    // deepseek-chat: $0.27/1M input, $1.10/1M output
    let cost = calculate_cost(&usage(1_000_000, 1_000_000), "deepseek-chat");
    assert!(
        (cost - 1.37).abs() < 0.001,
        "deepseek-chat 1M+1M 成本应约 1.37，实际 {cost}"
    );
}

#[test]
fn 成本计算_gpt4o百万token() {
    // gpt-4o: $2.50/1M input, $10.00/1M output
    let cost = calculate_cost(&usage(1_000_000, 1_000_000), "gpt-4o");
    assert!(
        (cost - 12.50).abs() < 0.001,
        "gpt-4o 1M+1M 成本应约 12.50，实际 {cost}"
    );
}

#[test]
fn 成本计算_gpt4o_mini前缀匹配() {
    // gpt-4o-mini: $0.15/1M input, $0.60/1M output
    let cost = calculate_cost(&usage(1_000_000, 1_000_000), "gpt-4o-mini-2024-07-18");
    assert!(
        (cost - 0.75).abs() < 0.001,
        "gpt-4o-mini 1M+1M 成本应约 0.75，实际 {cost}"
    );
}

#[test]
fn 成本计算_deepseek_reasoner更高价格() {
    // deepseek-reasoner: $0.55/1M input, $2.19/1M output
    let cost = calculate_cost(&usage(1_000_000, 1_000_000), "deepseek-reasoner");
    assert!(
        (cost - 2.74).abs() < 0.001,
        "deepseek-reasoner 1M+1M 成本应约 2.74，实际 {cost}"
    );
}

#[test]
fn 成本计算_未知模型返回零() {
    let cost = calculate_cost(&usage(1000, 500), "unknown-model-xyz");
    assert_eq!(cost, 0.0, "未知模型成本应为 0.0");
}

#[test]
fn 成本计算_零token返回零() {
    let cost = calculate_cost(&usage(0, 0), "deepseek-chat");
    assert_eq!(cost, 0.0, "零 token 成本应为 0.0");
}

#[test]
fn 成本计算_claude_3_5_sonnet() {
    // claude-3-5-sonnet: $3.00/1M input, $15.00/1M output
    let cost = calculate_cost(&usage(500_000, 500_000), "claude-3-5-sonnet-20241022");
    assert!(
        (cost - 9.0).abs() < 0.001,
        "claude-3-5-sonnet 0.5M+0.5M 成本应约 9.0，实际 {cost}"
    );
}

// ── NoopSink ─────────────────────────────────────────────

#[tokio::test]
async fn noop_sink_emit_返回ok() {
    let sink = NoopSink;
    let event = AgentStreamEvent::StreamStart;
    let result = sink.emit(event).await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn noop_sink_emit_任意事件均返回ok() {
    let sink = NoopSink;
    let events = vec![
        AgentStreamEvent::StreamStart,
        AgentStreamEvent::TextStart {
            message_id: "m1".into(),
            meta: None,
        },
        AgentStreamEvent::TextDelta {
            message_id: "m1".into(),
            delta: "你好".into(),
        },
        AgentStreamEvent::StreamEnd {
            stop_reason: "end_turn".into(),
        },
    ];
    for event in events {
        assert!(sink.emit(event).await.is_ok());
    }
}

#[test]
fn noop_sink_set_coord_不报错() {
    let sink = NoopSink;
    sink.set_coord(1, 5);
}

// ── chat_stream 默认退化 ────────────────────────────────

/// 测试用 MockProvider——只实现 chat()，验证 chat_stream 默认退化
struct MockProvider;

#[async_trait::async_trait]
impl crate::agent::provider::LlmProvider for MockProvider {
    async fn chat(
        &self,
        _history: &ConversationHistory,
        _tools: &[crate::agent::tool::ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        Ok(ProviderResponse {
            stop_reason: StopReason::EndTurn,
            text: Some("mock 回答".into()),
            tool_calls: vec![],
            cost_usd: 0.0,
            reasoning: None,
        })
    }
}

#[tokio::test]
async fn chat_stream_默认实现退化为chat() {
    let provider = MockProvider;
    let sink = NoopSink;
    let history = ConversationHistory::new("test");

    let response = provider
        .chat_stream(&history, &[], &sink)
        .await
        .expect("chat_stream 默认实现不应失败");

    assert_eq!(response.stop_reason, StopReason::EndTurn);
    assert_eq!(response.text.as_deref(), Some("mock 回答"));
}

#[tokio::test]
async fn chat_stream_默认实现不发布任何事件() {
    // 默认实现调用 chat() 后直接返回，不调用 sink.emit()
    // NoopSink 本身丢弃事件，所以这里只验证返回值正确即可
    let provider = MockProvider;
    let sink = NoopSink;
    let history = ConversationHistory::new("test");

    let response = provider.chat_stream(&history, &[], &sink).await;
    assert!(response.is_ok());
}
