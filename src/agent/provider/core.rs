//! 基于 genai 的 Provider 核心实现
//!
//! 将 genai 多 provider 能力封装为 [`LlmProvider`] trait 的实现 [`GenaiProvider`]。
//! 包含：
//! - `build_client`：从 [`LlmConfig`] 构造 genai `Client`
//! - `GenaiProvider`：`LlmProvider` 实现
//! - 转换函数：`ConversationHistory` ↔ genai `ChatRequest` / `ChatResponse`
//! - 成本计算：模型价格表
//!
//! Demo 函数见 `demo.rs`，可复用聊天工具见 `extra.rs`。

use crate::agent::tool::ToolSpec;
use crate::shared::config::loader::LlmConfig;
use crate::shared::schema::chat::{
    ContentBlock, ConversationHistory, MessageRole, ToolCall,
};
use crate::shared::schema::stream::AgentStreamEvent;

use super::provider_trait::{LlmProvider, ProviderResponse, StopReason, StreamEventSink};

use futures::StreamExt;
use genai::adapter::AdapterKind;
use genai::chat::{
    ChatOptions, ChatRequest, ChatResponse, ChatStreamEvent, ContentPart, MessageContent,
    StopReason as GenaiStopReason, Tool, ToolCall as GenaiToolCall,
    ToolResponse as GenaiToolResponse, Usage,
};
use genai::resolver::{AuthData, Endpoint};
use genai::{Client, ModelIden, ServiceTarget};
use uuid::Uuid;
use tracing::warn;

// ── Client 构造 ────────────────────────────────────────────

/// provider 配置字符串 → genai AdapterKind 映射
///
/// genai 的 AdapterKind 决定请求/响应的协议格式（原生 vs OpenAI 兼容）。
/// 项目配置用简短字符串声明 provider，此处统一映射。
fn provider_to_adapter(provider: &str) -> anyhow::Result<AdapterKind> {
    match provider {
        "openai" => Ok(AdapterKind::OpenAI),
        "deepseek" => Ok(AdapterKind::DeepSeek),
        "anthropic" => Ok(AdapterKind::Anthropic),
        "gemini" => Ok(AdapterKind::Gemini),
        "ollama" => Ok(AdapterKind::Ollama),
        // 后续按需扩展：groq / xai / cohere / bedrock_api ...
        other => anyhow::bail!("不支持的 provider: {other}"),
    }
}

/// 从应用配置构造 genai Client
///
/// 通过 ServiceTargetResolver 注入完整的 endpoint + auth + model + adapter，
/// 绕过 genai 默认的环境变量读取和 model name 推断，全部走项目 config。
/// 同时用 `with_adapter_kind` 将 client 绑定为单 provider，避免每次推断。
pub(crate) fn build_client(cfg: &LlmConfig) -> anyhow::Result<Client> {
    let adapter_kind = provider_to_adapter(&cfg.provider)?;
    let endpoint = Endpoint::from_owned(cfg.base_url.clone());
    let auth = AuthData::from_single(cfg.api_key.clone());
    let model_iden = ModelIden::new(adapter_kind, cfg.model.clone());

    // 构造完整 ServiceTarget，resolver 每次返回此目标，绕过 genai 默认推断
    let target = ServiceTarget {
        endpoint,
        auth,
        model: model_iden,
    };

    let client = Client::builder()
        .with_adapter_kind(adapter_kind)
        .with_service_target_resolver_fn(move |_inferred| Ok(target.clone()))
        .build();

    Ok(client)
}

// ── GenaiProvider ─────────────────────────────────────────

/// 基于 genai 的 Provider 实现
pub struct GenaiProvider {
    client: Client,
    model: String,
}

impl GenaiProvider {
    /// 从 [`LlmConfig`] 构造（复用 [`build_client`] 逻辑）
    pub fn from_config(cfg: &LlmConfig) -> anyhow::Result<Self> {
        let client = build_client(cfg)?;
        Ok(Self {
            client,
            model: cfg.model.clone(),
        })
    }
}

#[async_trait::async_trait]
impl LlmProvider for GenaiProvider {
    async fn chat(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        // 1. 转换：ConversationHistory → genai ChatRequest
        let chat_req = convert_history_to_genai(history, tools);

        // 2. 调用 genai
        let res = self.client.exec_chat(&self.model, chat_req, None).await?;

        // 3. 转换：genai ChatResponse → ProviderResponse
        Ok(convert_genai_response(res, &self.model))
    }

    // 覆盖 chat_stream 为真正的流式实现
    async fn chat_stream(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
    ) -> anyhow::Result<ProviderResponse> {
        self.do_chat_stream(history, tools, sink).await
    }
}

// ── 流式推理实现 ─────────────────────────────────────────

impl GenaiProvider {
    /// 流式推理的内部实现
    ///
    /// 消费 genai `ChatStream`，翻译事件并发布，最终聚合为 [`ProviderResponse`]。
    ///
    /// # 流程
    /// 1. 转换 history → genai `ChatRequest`（复用现有转换函数）
    /// 2. 开启 `capture_content` + `capture_usage`，发起流式请求
    /// 3. 消费每个 `ChatStreamEvent`，翻译为 [`AgentStreamEvent`] 经 sink 发布
    /// 4. 流结束后从 `StreamEnd` 聚合完整响应
    ///
    /// # emit 失败策略
    /// `sink.emit()` 返回 Err 时 warn 日志但不中断——
    /// redis 连接闪断不应导致 agent 核心推理中断。
    async fn do_chat_stream(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
    ) -> anyhow::Result<ProviderResponse> {
        // 1. 转换 history → genai ChatRequest（复用现有转换函数）
        let chat_req = convert_history_to_genai(history, tools);

        // 2. 构造 ChatOptions——开启 capture，用于流结束后聚合完整响应
        //    capture_tool_calls 必开：否则流式工具调用不会被聚合，
        //    captured_tool_calls() 返回空导致工具从未执行（历史 BUG 根因）
        let opts = ChatOptions::default()
            .with_capture_usage(true) // 捕获 token 用量（计算成本）
            .with_capture_content(true) // 捕获完整文本内容
            .with_capture_tool_calls(true) // 捕获完整工具调用（流式 ToolCallChunk 聚合）
            .with_capture_reasoning_content(true); // 捕获推理内容（DeepSeek thinking mode 多轮回传必需）

        // 3. 发起流式请求
        let chat_stream_resp = self
            .client
            .exec_chat_stream(&self.model, chat_req, Some(&opts))
            .await?;
        let mut chat_stream = chat_stream_resp.stream;

        // 4. 发出 StreamStart
        emit_event(sink, AgentStreamEvent::StreamStart).await;

        // 5. 状态跟踪（message_id 关联 start/delta/end）
        //    genai 不提供语义级 start/end 事件，由我们做状态机转换。
        //    每组 start/delta/end 共享一个 message_id。
        let mut text_message_id: Option<String> = None; // TextStart 时分配
        let mut reason_message_id: Option<String> = None; // ReasonStart 时分配
        // tool_call_id → 已发送的参数字节数（兼作 started 标记；一个流中可能有多个工具调用）
        // genai 的 capture_tool_call 在流式过程中累积 fn_arguments，每个 ToolCallChunk
        // 携带的是到目前为止的完整参数字符串，而非仅增量——因此需自行提取增量。
        let mut tool_args_sent: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();

        // 6. 消费流
        let mut stream_end_data: Option<genai::chat::StreamEnd> = None;
        while let Some(result) = chat_stream.next().await {
            match result? {
                ChatStreamEvent::Start => {
                    // genai 的 Start 事件，已被我们的 StreamStart 覆盖
                }

                ChatStreamEvent::Chunk(chunk) => {
                    // 文本增量
                    let msg_id = match &text_message_id {
                        Some(id) => id.clone(),
                        None => {
                            // 首次见到 text chunk → 分配 message_id + 发 TextStart
                            let id = Uuid::new_v4().to_string();
                            emit_event(sink, AgentStreamEvent::TextStart {
                                message_id: id.clone(),
                                meta: None, // 当前始终 None，后续扩展时填充
                            })
                            .await;
                            text_message_id = Some(id.clone());
                            id
                        }
                    };
                    emit_event(sink, AgentStreamEvent::TextDelta {
                        message_id: msg_id,
                        delta: chunk.content.clone(),
                    })
                    .await;
                }

                ChatStreamEvent::ReasoningChunk(chunk) => {
                    // 推理增量（如 deepseek-reasoner 的思考过程）
                    let msg_id = match &reason_message_id {
                        Some(id) => id.clone(),
                        None => {
                            let id = Uuid::new_v4().to_string();
                            emit_event(sink, AgentStreamEvent::ReasonStart {
                                message_id: id.clone(),
                            })
                            .await;
                            reason_message_id = Some(id.clone());
                            id
                        }
                    };
                    emit_event(sink, AgentStreamEvent::ReasonDelta {
                        message_id: msg_id,
                        delta: chunk.content.clone(),
                    })
                    .await;
                }

                ChatStreamEvent::ToolCallChunk(chunk) => {
                    // 工具调用增量——message_id 直接用 tool_call_id
                    let tc = &chunk.tool_call;
                    let id = tc.call_id.clone();

                    // 首次见到此 tool_call_id → ToolStart
                    if !tool_args_sent.contains_key(&id) {
                        tool_args_sent.insert(id.clone(), 0);
                        emit_event(sink, AgentStreamEvent::ToolStart {
                            message_id: id.clone(), // = tool_call_id
                            tool_name: tc.fn_name.clone(),
                        })
                        .await;
                    }
                    // 参数增量——genai 返回累积值，提取本次新增部分
                    // 注意：用 as_str() 而非 to_string()，避免 Value::String 的 JSON 二次转义
                    let full_args = tc.fn_arguments.as_str().unwrap_or("");
                    let prev_len = tool_args_sent.get(&id).copied().unwrap_or(0);
                    if full_args.len() > prev_len {
                        let delta = full_args[prev_len..].to_string();
                        tool_args_sent.insert(id.clone(), full_args.len());
                        emit_event(sink, AgentStreamEvent::ToolDelta {
                            message_id: id.clone(),
                            delta,
                        })
                        .await;
                    }
                }

                ChatStreamEvent::End(end) => {
                    stream_end_data = Some(end);
                }

                _ => {
                    // ThoughtSignatureChunk 等其他事件暂不处理
                }
            }
        }

        // 7. 从 StreamEnd 聚合 ProviderResponse（在发 End 事件之前提取，因为 whole 需要）
        let end = stream_end_data
            .ok_or_else(|| anyhow::anyhow!("流式响应异常终止：未收到 End 事件"))?;

        // 映射 stop_reason
        let stop_reason = map_genai_stop_reason(end.captured_stop_reason.as_ref());

        // 提取完整文本
        let text = end.captured_first_text().map(|s| s.to_string());

        // 提取工具调用列表
        let tool_calls: Vec<ToolCall> = end
            .captured_tool_calls()
            .unwrap_or_default()
            .into_iter()
            .map(|tc| ToolCall {
                id: tc.call_id.clone(),
                name: tc.fn_name.clone(),
                args: tc.fn_arguments.clone(),
            })
            .collect();

        // 提取推理内容（DeepSeek thinking mode）——多轮对话中必须回传给 API
        let reasoning = end.captured_reasoning_content.clone();

        // 计算成本
        let cost_usd = end
            .captured_usage
            .as_ref()
            .map(|usage| calculate_cost(usage, &self.model))
            .unwrap_or(0.0);

        // 8. 发出各内容的 End 事件（如果曾 Started），TextEnd 携带 whole
        if let Some(msg_id) = &text_message_id {
            emit_event(sink, AgentStreamEvent::TextEnd {
                message_id: msg_id.clone(),
                whole: text.clone(), // 从聚合结果填充完整文本
            })
            .await;
        }
        if let Some(msg_id) = &reason_message_id {
            emit_event(sink, AgentStreamEvent::ReasonEnd {
                message_id: msg_id.clone(),
            })
            .await;
        }
        for id in tool_args_sent.keys() {
            emit_event(sink, AgentStreamEvent::ToolEnd {
                message_id: id.clone(),
            })
            .await;
        }

        // 9. 发出 StreamEnd
        let stop_reason_str = match &stop_reason {
            StopReason::EndTurn => "end_turn",
            StopReason::ToolUse => "tool_use",
            StopReason::MaxTokens => "max_tokens",
            StopReason::Other(s) => s,
        };
        emit_event(sink, AgentStreamEvent::StreamEnd {
            stop_reason: stop_reason_str.to_string(),
        })
        .await;

        // 10. 返回 ProviderResponse（与 chat() 返回值格式完全一致）
        Ok(ProviderResponse {
            stop_reason,
            text,
            tool_calls,
            cost_usd,
            reasoning,
        })
    }
}

/// 发布流式事件——根据事件类型自动选择重试策略
///
/// - **Delta 类事件**（TextDelta / ReasonDelta / ToolDelta / StateDelta）：
///   publish 失败时 warn 但不中断——丢失少量字符/片段对用户体验影响极小
/// - **关键事件**（Start / End / Result / Suspended / StreamStart / StreamEnd / StreamError 等）：
///   publish 失败时 retry 最多 3 次（间隔 200ms / 500ms / 1s），
///   全部失败后 warn 但不中断——丢失关键事件会导致前端状态机错乱（如无 TOOL_CALL_START 则 TOOL_CALL_ARGS 报错）
pub(crate) async fn emit_event(sink: &dyn StreamEventSink, event: AgentStreamEvent) {
    if event.is_delta() {
        // Delta 事件：warn 不重试
        if let Err(e) = sink.emit(event).await {
            tracing::warn!(error = %e, "Delta 流式事件发布失败（已丢弃）");
        }
    } else {
        // 关键事件：retry 最多 3 次
        let max_retries = 3;
        let backoffs = [200, 500, 1000]; // 毫秒
        for attempt in 0..=max_retries {
            match sink.emit(event.clone()).await {
                Ok(()) => return,
                Err(e) if attempt < max_retries => {
                    tracing::warn!(
                        error = %e,
                        attempt = attempt + 1,
                        max = max_retries + 1,
                        "关键流式事件发布失败，准备重试"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(
                        backoffs[attempt],
                    ))
                    .await;
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        attempts = max_retries + 1,
                        "关键流式事件重试全部失败（已丢弃）"
                    );
                }
            }
        }
    }
}

// ── 转换函数 ───────────────────────────────────────────────

/// 我们的 `ConversationHistory` → genai `ChatRequest`
///
/// 遍历 history 中的消息，按角色映射到 genai 的 `ChatMessage`，
/// system 消息合并到 `ChatRequest.system` 字段，工具规格注入 tools。
pub(crate) fn convert_history_to_genai(
    history: &ConversationHistory,
    tools: &[ToolSpec],
) -> ChatRequest {
    let mut system_prompt: Option<String> = None;
    let mut messages: Vec<genai::chat::ChatMessage> = Vec::new();

    for msg in &history.messages {
        match msg.role {
            MessageRole::System => {
                let text = extract_text(&msg.content);
                match &mut system_prompt {
                    Some(s) => {
                        s.push('\n');
                        s.push_str(&text);
                    }
                    None => system_prompt = Some(text),
                }
            }
            MessageRole::User => {
                let parts = convert_blocks_to_parts(&msg.content);
                if parts.is_empty() {
                    continue; // 纯 Artifact 消息（防御性跳过，正常 user 消息必有文本）
                }
                messages.push(genai::chat::ChatMessage::user(MessageContent::from_parts(parts)));
            }
            MessageRole::Assistant => {
                let parts = convert_blocks_to_parts(&msg.content);
                // ADR-028 决策 6（review 修订）：块级过滤后 parts 为空的非 System 消息整条跳过——
                // 纯 Artifact 消息若仍构造 ChatMessage 会序列化为 content: []，
                // 多数 provider 拒绝空 content 的 assistant 消息
                if parts.is_empty() {
                    continue;
                }
                messages
                    .push(genai::chat::ChatMessage::assistant(MessageContent::from_parts(parts)));
            }
            MessageRole::Tool => {
                let parts = convert_blocks_to_parts(&msg.content);
                if parts.is_empty() {
                    continue; // 防御性跳过（正常 tool 消息必有 ToolResponse part）
                }
                messages.push(genai::chat::ChatMessage::tool(MessageContent::from_parts(parts)));
            }
        }
    }

    let mut req = ChatRequest::new(messages);
    if let Some(system) = system_prompt {
        req = req.with_system(system);
    }

    // 注入工具定义
    for spec in tools {
        let tool = Tool::new(&spec.name)
            .with_description(&spec.description)
            .with_schema(spec.schema.clone());
        req = req.append_tool(tool);
    }

    req
}

/// 从消息内容块中提取纯文本（合并多个 Text 块）
fn extract_text(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 我们的 `ContentBlock` → genai `ContentPart` 转换
pub(crate) fn convert_blocks_to_parts(blocks: &[ContentBlock]) -> Vec<ContentPart> {
    blocks
        .iter()
        // ADR-028 决策 6：Artifact 块不进 LLM 上下文——run 内新写入的 artifact 消息
        // 在 session.history 中，推理前必须剔除，否则 genai 序列化未知块类型报错
        .filter(|b| !matches!(b, ContentBlock::Artifact { .. }))
        .map(|block| match block {
            ContentBlock::Text { text } => ContentPart::Text(text.clone()),
            ContentBlock::ToolUse { id, name, input } => {
                ContentPart::ToolCall(GenaiToolCall {
                    call_id: id.clone(),
                    fn_name: name.clone(),
                    fn_arguments: input.clone(),
                    thought_signatures: None,
                })
            }
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                ..
            } => ContentPart::ToolResponse(GenaiToolResponse {
                call_id: tool_use_id.clone(),
                fn_name: None,
                content: content.clone(),
            }),
            // 推理内容回传——genai OpenAI 适配器将其提升为 assistant 消息的 reasoning_content 字段
            ContentBlock::Reasoning { reasoning } => {
                ContentPart::ReasoningContent(reasoning.clone())
            }
            // 已被上方 filter 剔除，不可达（保持 exhaustive match 完整性）
            ContentBlock::Artifact { .. } => unreachable!("Artifact 块已在过滤中剔除"),
        })
        .collect()
}

/// genai `StopReason` → 我们的 `StopReason`
///
/// 流式和非流式两条路径共用，避免重复代码。
pub(crate) fn map_genai_stop_reason(reason: Option<&GenaiStopReason>) -> StopReason {
    match reason {
        Some(GenaiStopReason::Completed(_)) => StopReason::EndTurn,
        Some(GenaiStopReason::ToolCall(_)) => StopReason::ToolUse,
        Some(GenaiStopReason::MaxTokens(_)) => StopReason::MaxTokens,
        Some(other) => StopReason::Other(other.raw().to_string()),
        None => StopReason::EndTurn,
    }
}

/// genai `ChatResponse` → 我们的 `ProviderResponse`
///
/// 根据 genai 的 `StopReason` 映射到我们的 [`StopReason`]，
/// 提取文本和工具调用，计算成本。
fn convert_genai_response(res: ChatResponse, model: &str) -> ProviderResponse {
    let stop_reason = map_genai_stop_reason(res.stop_reason.as_ref());

    // 提取文本
    let text = res.first_text().map(|s| s.to_string());

    // 提取工具调用
    let tool_calls: Vec<ToolCall> = res
        .tool_calls()
        .into_iter()
        .map(|tc| ToolCall {
            id: tc.call_id.clone(),
            name: tc.fn_name.clone(),
            args: tc.fn_arguments.clone(),
        })
        .collect();

    let cost_usd = calculate_cost(&res.usage, model);

    if cost_usd > 0.0 {
        tracing::debug!(
            model = model,
            cost_usd = cost_usd,
            input_tokens = res.usage.prompt_tokens.unwrap_or(0),
            output_tokens = res.usage.completion_tokens.unwrap_or(0),
            "Provider 推理成本",
        );
    }

    // 提取推理内容（DeepSeek thinking mode）——多轮对话中必须回传给 API
    let reasoning = res.reasoning_content.clone();

    ProviderResponse {
        stop_reason,
        text,
        tool_calls,
        cost_usd,
        reasoning,
    }
}

/// 成本计算：从 genai 返回的 token 用量计算美元成本
///
/// 查询模型价格表（硬编码常用模型的每百万 token 价格），
/// 按 input_tokens × input_price + output_tokens × output_price 计算。
/// 未收录的模型返回 0.0（仅 warn 一次）。
pub(crate) fn calculate_cost(usage: &Usage, model: &str) -> f64 {
    let Some((input_per_m, output_per_m)) = model_pricing(model) else {
        warn!(model = model, "模型不在价格表中，成本计算跳过");
        return 0.0;
    };

    let input_tokens = usage.prompt_tokens.unwrap_or(0) as f64;
    let output_tokens = usage.completion_tokens.unwrap_or(0) as f64;

    (input_tokens / 1_000_000.0) * input_per_m + (output_tokens / 1_000_000.0) * output_per_m
}

/// 模型价格表（每百万 token 的美元价格）
///
/// 返回 `(input_price_per_million, output_price_per_million)`。
/// 价格来源：各 provider 官方定价（2025 年），后续迁移到配置文件。
/// 仅做前缀匹配，如 `deepseek-chat` 匹配 `deepseek-chat` 和 `deepseek-chat-v3`。
fn model_pricing(model: &str) -> Option<(f64, f64)> {
    // DeepSeek
    if model.starts_with("deepseek-v4-flash") {
        return Some((0.14, 0.28));
    }
    if model.starts_with("deepseek-chat") || model.starts_with("deepseek-v3") {
        return Some((0.27, 1.10));
    }
    if model.starts_with("deepseek-reasoner") || model.starts_with("deepseek-r1") {
        return Some((0.55, 2.19));
    }
    // OpenAI
    if model.starts_with("gpt-4o-mini") {
        return Some((0.15, 0.60));
    }
    if model.starts_with("gpt-4o") {
        return Some((2.50, 10.00));
    }
    if model.starts_with("gpt-4-turbo") {
        return Some((10.00, 30.00));
    }
    // Anthropic
    if model.starts_with("claude-3-5-sonnet") || model.starts_with("claude-3.5-sonnet") {
        return Some((3.00, 15.00));
    }
    if model.starts_with("claude-3-5-haiku") || model.starts_with("claude-3.5-haiku") {
        return Some((0.80, 4.00));
    }
    if model.starts_with("claude-3-opus") {
        return Some((15.00, 75.00));
    }
    None
}
