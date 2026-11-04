//! Provider trait 单元测试（步骤 5 + 步骤 3）
//!
//! 聚焦纯逻辑：
//! - `StopReason`：枚举相等性
//! - `ProviderResponse::to_message`：EndTurn / ToolUse / MaxTokens 各分支的消息构造
//! - `calculate_cost`：已知模型定价、未知模型返回 0.0
//! - `NoopSink`：空 sink emit 返回 ok
//! - `chat_stream` 默认退化：MockProvider 只实现 chat() 验证默认调用路径

use std::sync::atomic::{AtomicBool, Ordering};

use futures::StreamExt;

use crate::agent::provider::core::{calculate_cost, normalize_base_url};
use crate::agent::provider::{
    build_provider_from_endpoint, LlmProvider, NoopSink, ProviderResponse, ResolvedLlmEndpoint,
    StopReason, StreamEventSink,
};
use crate::shared::schema::chat::{ContentBlock, ConversationHistory, MessageRole, ToolCall};
use crate::shared::schema::stream::AgentStreamEvent;
use genai::chat::Usage;
use serde_json::json;

// ── build_provider_from_endpoint（运行时端点 → Provider，plan 24 步骤 2） ───

/// 构造一个合法的运行时 LLM 端点（build_client 只构造 client，不联网）
fn llm_endpoint(provider: &str, model: &str) -> ResolvedLlmEndpoint {
    ResolvedLlmEndpoint {
        base_url: "http://x".into(),
        provider: provider.into(),
        model: model.into(),
        api_key: "sk-x".into(),
        tls_insecure: false,
    }
}

#[test]
fn build_provider_from_endpoint_合法openai端点成功() {
    let ep = llm_endpoint("openai", "gpt-4o-mini");
    let provider = build_provider_from_endpoint(&ep).expect("构造失败");
    // 返回的可构建 provider 非空（不联网，仅构造 client）
    let _ = provider;
}

#[test]
fn build_provider_from_endpoint_未知provider返回错误() {
    let ep = llm_endpoint("unknown-provider", "gpt-4o-mini");
    assert!(
        build_provider_from_endpoint(&ep).is_err(),
        "未知 provider 构造应失败"
    );
}

// ── normalize_base_url（结尾斜杠归一化，防 genai Url::join 吞最后一段路径）───

/// 模拟 genai OpenAI/DeepSeek 适配器的路径拼接：`base.join("chat/completions")`。
/// 无结尾斜杠时，相对 join 会覆盖最后一段路径（把 `/aigw/v1` 变 `/aigw/chat/completions`）。
fn join_chat_completions(base: &str) -> String {
    let url = reqwest::Url::parse(&normalize_base_url(base)).expect("可解析");
    url.join("chat/completions").expect("可 join").to_string()
}

#[test]
fn base_url_缺结尾斜杠_补斜杠后join追加到v1() {
    // 回归用例：header 配置 `.../aigw/v1`（无斜杠）时，`/v1` 不应被吞
    let full = join_chat_completions("https://36.137.45.170:18666/aigw/v1");
    assert_eq!(
        full,
        "https://36.137.45.170:18666/aigw/v1/chat/completions",
        "末尾补斜杠后 join 应保留 /v1"
    );
}

#[test]
fn base_url_已有结尾斜杠_保持不变() {
    assert_eq!(
        normalize_base_url("https://api.deepseek.com/v1/"),
        "https://api.deepseek.com/v1/"
    );
}

#[test]
fn base_url_无路径根域_补斜杠() {
    assert_eq!(normalize_base_url("https://host"), "https://host/");
}

#[test]
fn base_url_空串_归一为空斜杠() {
    assert_eq!(normalize_base_url(""), "/");
}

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
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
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
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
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
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    };
    let msg = resp.to_message();
    assert!(matches!(msg.role, MessageRole::Assistant));
    // ToolUse 分支正文与会工具调用并存——先 Text（流式正文）后 ToolUse
    assert_eq!(msg.content.len(), 2);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::Text { text } if text == "正在查询"
    ));
    assert!(matches!(
        &msg.content[1],
        ContentBlock::ToolUse { id, name, .. }
            if id == "call_1" && name == "get_weather"
    ));
}

#[test]
fn 响应消息_tooluse无正文时仅生成工具调用消息() {
    let tool_calls = vec![ToolCall {
        id: "call_1".into(),
        name: "get_weather".into(),
        args: json!({"city": "北京"}),
    }];
    let resp = ProviderResponse {
        stop_reason: StopReason::ToolUse,
        text: None,
        tool_calls: tool_calls.clone(),
        cost_usd: 0.005,
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    };
    let msg = resp.to_message();
    assert_eq!(msg.content.len(), 1);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::ToolUse { id, name, .. }
            if id == "call_1" && name == "get_weather"
    ));
}

#[test]
fn 响应消息_maxtokens保留部分文本() {
    // MaxTokens 不是 EndTurn，走 else 分支；截断/部分正文同样保留（不吞输出）
    let resp = ProviderResponse {
        stop_reason: StopReason::MaxTokens,
        text: Some("被截断的文本".into()),
        tool_calls: vec![],
        cost_usd: 0.0,
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    };
    let msg = resp.to_message();
    assert_eq!(msg.content.len(), 1);
    assert!(matches!(
        &msg.content[0],
        ContentBlock::Text { text } if text == "被截断的文本"
    ));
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
                model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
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

// ════════════════════════════════════════════════════════════════
// ADR-025：chunk 级取消（StreamAccum / consume_stream_loop / 部分输出组装）
// ════════════════════════════════════════════════════════════════

use crate::agent::provider::core::{
    build_partial_end_events, build_partial_response, consume_stream_loop, StreamAccum,
};
use genai::chat::{
    ChatStreamEvent, StreamChunk, StreamEnd, ToolChunk, ToolCall as GenaiToolCall,
};

/// 构造 genai 文本 chunk
fn text_chunk(content: &str) -> ChatStreamEvent {
    ChatStreamEvent::Chunk(StreamChunk {
        content: content.into(),
    })
}

/// 构造 genai 工具参数 chunk（fn_arguments 为 JSON 字符串——流式累积形态）
fn tool_chunk(id: &str, name: &str, args_json: &str) -> ChatStreamEvent {
    ChatStreamEvent::ToolCallChunk(ToolChunk {
        tool_call: GenaiToolCall {
            call_id: id.into(),
            fn_name: name.into(),
            fn_arguments: serde_json::Value::String(args_json.into()),
            thought_signatures: None,
        },
    })
}

// ── 流累积状态机 ──

#[test]
fn 流累积_首个文本chunk分配消息id并翻译为start与delta() {
    let mut accum = StreamAccum::new();
    let events = accum.on_event(&text_chunk("你好"));

    assert_eq!(events.len(), 2, "首个 chunk 应产出 TextStart + TextDelta");
    match (&events[0], &events[1]) {
        (AgentStreamEvent::TextStart { message_id, .. }, AgentStreamEvent::TextDelta { message_id: d_id, delta }) => {
            assert_eq!(message_id, d_id, "Start / Delta 应共用同一 message_id");
            assert_eq!(delta, "你好");
        }
        other => panic!("期望 TextStart + TextDelta，实际 {other:?}"),
    }
    // 部分文本已累积
    assert_eq!(accum.partial_text(), "你好");
    assert!(accum.text_message_id().is_some());
}

#[test]
fn 流累积_后续文本chunk只产delta且累积拼接() {
    let mut accum = StreamAccum::new();
    let first_id = match &accum.on_event(&text_chunk("前"))[0] {
        AgentStreamEvent::TextStart { message_id, .. } => message_id.clone(),
        other => panic!("期望 TextStart，实际 {other:?}"),
    };
    let events = accum.on_event(&text_chunk("后"));
    assert_eq!(events.len(), 1, "后续 chunk 应只产 TextDelta");
    match &events[0] {
        AgentStreamEvent::TextDelta { message_id, delta } => {
            assert_eq!(message_id, &first_id, "同一消息组 message_id 不变");
            assert_eq!(delta, "后");
        }
        other => panic!("期望 TextDelta，实际 {other:?}"),
    }
    assert_eq!(accum.partial_text(), "前后");
}

#[test]
fn 流累积_推理chunk翻译与累积() {
    let mut accum = StreamAccum::new();
    let events = accum.on_event(&ChatStreamEvent::ReasoningChunk(StreamChunk {
        content: "思考中".into(),
    }));
    assert_eq!(events.len(), 2, "首个推理 chunk 应产出 ReasonStart + ReasonDelta");
    assert!(matches!(&events[0], AgentStreamEvent::ReasonStart { .. }));
    assert_eq!(accum.partial_reasoning(), "思考中");
}

#[test]
fn 流累积_工具chunk增量发送() {
    let mut accum = StreamAccum::new();
    // 参数按字节增量提取（genai 返回累积值）
    let first = accum.on_event(&tool_chunk("call_1", "echo", r#"{"input":"he"#));
    assert_eq!(first.len(), 2, "首个工具 chunk 应产出 ToolStart + ToolDelta");
    assert!(matches!(&first[0], AgentStreamEvent::ToolStart { message_id, .. } if message_id == "call_1"));
    assert!(accum.has_open_tool_group(), "工具组应处于开启状态");

    let second = accum.on_event(&tool_chunk("call_1", "echo", r#"{"input":"hello"}"#));
    assert_eq!(second.len(), 1);
    match &second[0] {
        AgentStreamEvent::ToolDelta { message_id, delta } => {
            assert_eq!(message_id, "call_1");
            assert_eq!(delta, "llo\"}", "仅增量部分");
        }
        other => panic!("期望 ToolDelta，实际 {other:?}"),
    }
}

// ── chunk 级取消：消费循环 ──

#[tokio::test]
async fn chunk级取消_流循环中途置位提前break() {
    // 流依次产生 A / B / C；C 到达前令牌被置位（模拟 watcher 500ms 内置位）→ C 应被跳过
    let token = std::sync::Arc::new(AtomicBool::new(false));
    let token_c = token.clone();
    let mut stream = futures::stream::iter(vec![
        Ok::<_, genai::Error>(text_chunk("A")),
        Ok(text_chunk("B")),
        Ok(text_chunk("C")),
    ])
    .map(move |item| {
        // 模拟 watcher：第三个 chunk 到达时置位令牌（消费循环在下一个事件前检查）
        if let Ok(ChatStreamEvent::Chunk(StreamChunk { content })) = &item {
            if content == "C" {
                token_c.store(true, Ordering::Relaxed);
            }
        }
        item
    });
    let mut accum = StreamAccum::new();
    let sink = NoopSink;

    let result = consume_stream_loop(&mut stream, Some(token.as_ref()), &mut accum, &sink)
        .await
        .expect("消费流失败");

    assert!(result.cancelled, "令牌置位应触发提前 break");
    assert!(result.end.is_none(), "提前 break 不应收到 End 事件");
    assert_eq!(accum.partial_text(), "AB", "C 应被跳过（秒级中断语义）");
}

#[tokio::test]
async fn chunk级取消_无令牌走完整路径() {
    // cancel = None → 消费到流结束，不触发 break（默认退化等价）
    let mut stream = futures::stream::iter(vec![
        Ok::<_, genai::Error>(text_chunk("完整")),
        Ok(ChatStreamEvent::End(StreamEnd::default())),
    ]);
    let mut accum = StreamAccum::new();
    let sink = NoopSink;

    let result = consume_stream_loop(&mut stream, None, &mut accum, &sink)
        .await
        .expect("消费流失败");

    assert!(!result.cancelled, "无令牌不应 break");
    assert!(result.end.is_some(), "完整路径应收到 End 事件");
    assert_eq!(accum.partial_text(), "完整");
}

// ── 部分输出组装 ──

#[test]
fn chunk级取消_部分文本组装() {
    let mut accum = StreamAccum::new();
    accum.on_event(&text_chunk("你好"));
    accum.on_event(&text_chunk("世界"));

    let resp = build_partial_response(&accum);
    // 部分文本保留；工具调用丢弃；成本 0；stop_reason = Other("cancelled")
    assert_eq!(resp.stop_reason, StopReason::Other("cancelled".into()));
    assert_eq!(resp.text.as_deref(), Some("你好世界"));
    assert!(resp.tool_calls.is_empty(), "部分工具调用必须丢弃");
    assert_eq!(resp.cost_usd, 0.0, "无 End → 无 usage → 成本 0（已知限制）");
    assert!(resp.reasoning.is_none());

    // 补发 TextEnd（whole = 累积部分文本）
    let ends = build_partial_end_events(&accum);
    assert_eq!(ends.len(), 1);
    match &ends[0] {
        AgentStreamEvent::TextEnd { message_id, whole } => {
            assert_eq!(whole.as_deref(), Some("你好世界"));
            assert_eq!(message_id, accum.text_message_id().unwrap());
        }
        other => panic!("期望 TextEnd，实际 {other:?}"),
    }
}

#[test]
fn chunk级取消_部分工具调用丢弃() {
    let mut accum = StreamAccum::new();
    accum.on_event(&tool_chunk("call_1", "echo", r#"{"input":"he"#));
    accum.on_event(&tool_chunk("call_1", "echo", r#"{"input":"hello"}"#));

    let resp = build_partial_response(&accum);
    assert!(resp.tool_calls.is_empty(), "半途 break 的工具调用不落盘（配对完整性红线）");

    // 工具组不补 End（不伪造成完整调用）
    let ends = build_partial_end_events(&accum);
    assert!(
        ends.iter().all(|e| !matches!(e, AgentStreamEvent::ToolEnd { .. })),
        "部分工具调用不应补发 ToolEnd，实际：{ends:?}"
    );
    assert!(ends.is_empty(), "仅有工具组时无 End 可补");
}

#[test]
fn chunk级取消_空内容不产出空消息载体() {
    let accum = StreamAccum::new();
    // 无任何 chunk——break 时空累积
    let resp = build_partial_response(&accum);
    assert!(resp.text.is_none(), "空文本应为 None（不产生空 content 消息）");
    assert!(resp.reasoning.is_none());
    assert!(resp.tool_calls.is_empty());
    assert!(build_partial_end_events(&accum).is_empty(), "未开启消息组无 End 可补");
}

#[test]
fn chunk级取消_推理与文本同组补发两个end() {
    let mut accum = StreamAccum::new();
    accum.on_event(&ChatStreamEvent::ReasoningChunk(StreamChunk {
        content: "思考".into(),
    }));
    accum.on_event(&text_chunk("回答"));

    let resp = build_partial_response(&accum);
    assert_eq!(resp.reasoning.as_deref(), Some("思考"));
    assert_eq!(resp.text.as_deref(), Some("回答"));

    let ends = build_partial_end_events(&accum);
    assert_eq!(ends.len(), 2, "推理 + 文本组各补一个 End");
    // 组装顺序：文本组先、推理组后（与 build_partial_end_events 实现一致）
    assert!(matches!(&ends[0], AgentStreamEvent::TextEnd { .. }));
    assert!(matches!(&ends[1], AgentStreamEvent::ReasonEnd { .. }));
}
