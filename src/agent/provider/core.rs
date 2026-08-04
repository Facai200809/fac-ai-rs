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

use super::provider_trait::{LlmProvider, ProviderResponse, StopReason};

use genai::adapter::AdapterKind;
use genai::chat::{
    ChatRequest, ChatResponse, ContentPart, MessageContent, StopReason as GenaiStopReason, Tool,
    ToolCall as GenaiToolCall, ToolResponse as GenaiToolResponse, Usage,
};
use genai::resolver::{AuthData, Endpoint};
use genai::{Client, ModelIden, ServiceTarget};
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
}

// ── 转换函数 ───────────────────────────────────────────────

/// 我们的 `ConversationHistory` → genai `ChatRequest`
///
/// 遍历 history 中的消息，按角色映射到 genai 的 `ChatMessage`，
/// system 消息合并到 `ChatRequest.system` 字段，工具规格注入 tools。
fn convert_history_to_genai(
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
                messages.push(genai::chat::ChatMessage::user(MessageContent::from_parts(parts)));
            }
            MessageRole::Assistant => {
                let parts = convert_blocks_to_parts(&msg.content);
                messages
                    .push(genai::chat::ChatMessage::assistant(MessageContent::from_parts(parts)));
            }
            MessageRole::Tool => {
                let parts = convert_blocks_to_parts(&msg.content);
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
fn convert_blocks_to_parts(blocks: &[ContentBlock]) -> Vec<ContentPart> {
    blocks
        .iter()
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
        })
        .collect()
}

/// genai `ChatResponse` → 我们的 `ProviderResponse`
///
/// 根据 genai 的 `StopReason` 映射到我们的 [`StopReason`]，
/// 提取文本和工具调用，计算成本。
fn convert_genai_response(res: ChatResponse, model: &str) -> ProviderResponse {
    let stop_reason = match &res.stop_reason {
        Some(GenaiStopReason::Completed(_)) => StopReason::EndTurn,
        Some(GenaiStopReason::ToolCall(_)) => StopReason::ToolUse,
        Some(GenaiStopReason::MaxTokens(_)) => StopReason::MaxTokens,
        Some(other) => StopReason::Other(other.raw().to_string()),
        None => StopReason::EndTurn,
    };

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

    ProviderResponse {
        stop_reason,
        text,
        tool_calls,
        cost_usd,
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
