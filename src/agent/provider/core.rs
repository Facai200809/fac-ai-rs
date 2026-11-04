//! 基于 genai 的 Provider 核心实现
//!
//! 将 genai 多 provider 能力封装为 [`LlmProvider`] trait 的实现 [`GenaiProvider`]。
//! 包含：
//! - `build_client`：从 [`ResolvedLlmEndpoint`] 构造 genai `Client`（DB / env 两源归一）
//! - `GenaiProvider`：`LlmProvider` 实现
//! - 转换函数：`ConversationHistory` ↔ genai `ChatRequest` / `ChatResponse`
//! - 成本计算：模型价格表
//!
//! Demo 函数见 `demo.rs`，可复用聊天工具见 `extra.rs`。

use std::sync::atomic::{AtomicBool, Ordering};

use crate::agent::tool::ToolSpec;
use crate::shared::schema::chat::{
    ContentBlock, ConversationHistory, MessageRole, ToolCall,
};
use crate::shared::schema::stream::AgentStreamEvent;

use super::provider_trait::{LlmProvider, ProviderResponse, StopReason, StreamEventSink};
use super::ResolvedLlmEndpoint;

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

/// 从运行时端点构造 genai Client（DRAD plan 24 步骤 6，唯一构造路径）
///
/// 通过 ServiceTargetResolver 注入完整的 endpoint + auth + model + adapter，
/// 绕过 genai 默认的环境变量读取和 model name 推断，全部走 `ResolvedLlmEndpoint`。
/// 同时用 `with_adapter_kind` 将 client 绑定为单 provider，避免每次推断。
pub(crate) fn build_client(ep: &ResolvedLlmEndpoint) -> anyhow::Result<Client> {
    let adapter_kind = provider_to_adapter(&ep.provider)?;
    // 归一化 base_url：缺失结尾 `/` 时补上。genai 的 OpenAI/DeepSeek 适配器用
    // `Url::join("chat/completions")` 追加操作路径，若 base_url 以非斜杠结尾，
    // 相对 join 会覆盖最后一个路径段——把 `.../aigw/v1` 变成 `.../aigw/chat/completions`
    // （`/v1` 被吞）。genai 所有默认端点均以 `/` 结尾，故此处统一补齐。
    let base_url = normalize_base_url(&ep.base_url);
    let endpoint = Endpoint::from_owned(base_url);
    let auth = AuthData::from_single(ep.api_key.clone());
    let model_iden = ModelIden::new(adapter_kind, ep.model.clone());

    let target = ServiceTarget {
        endpoint,
        auth,
        model: model_iden,
    };

    // 从端点的 tls_insecure（DB 源取 `[llm] tls-insecure`，env 源取 `LLM_TLS_INSECURE`）决定是否
    // 跳过 TLS 证书校验。自建网关证书不受信任时用（如内网自签证书）；
    // 生产环境睁眼关闭校验会暴露 MITM，慎用。
    let tls_insecure = ep.tls_insecure;

    let client = if tls_insecure {
        // 关闭证书校验时自建 reqwest client 注入（danger_accept_invalid_certs 是 reqwest 层能力，
        // genai 的 WebConfig 不透出，只能走 with_reqwest 注入）
        let reqwest_client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()?;
        Client::builder()
            .with_reqwest(reqwest_client)
            .with_adapter_kind(adapter_kind)
            .with_service_target_resolver_fn(move |_inferred| Ok(target.clone()))
            .build()
    } else {
        // 默认路径：完全交给 genai（保持 gzip/http2/tcp_nodelay 等默认优化不变）
        Client::builder()
            .with_adapter_kind(adapter_kind)
            .with_service_target_resolver_fn(move |_inferred| Ok(target.clone()))
            .build()
    };

    Ok(client)
}

/// 归一化运行时端点 base_url：确保结尾有 `/`
///
/// 缺失的补上 `/`（如 `.../aigw/v1` → `.../aigw/v1/`），已带 `/` 的保持不变。
/// 避免 genai 的 `Url::join("chat/completions")` 因末尾无斜杠而覆盖路径最后一段。
pub(crate) fn normalize_base_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.ends_with('/') {
        trimmed.to_string()
    } else {
        format!("{trimmed}/")
    }
}

// ── GenaiProvider ─────────────────────────────────────────

/// 基于 genai 的 Provider 实现
pub struct GenaiProvider {
    client: Client,
    model: String,
}

impl GenaiProvider {
    /// 从运行时端点构造（plan 24 步骤 2，DB/env 两源归一入口）
    pub fn from_endpoint(ep: &ResolvedLlmEndpoint) -> anyhow::Result<Self> {
        let client = build_client(ep)?;
        Ok(Self {
            client,
            model: ep.model.clone(),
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

    // 覆盖 chat_stream 为真正的流式实现（内部统一走 cancellable 版本，cancel = None 即完整路径）
    async fn chat_stream(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
    ) -> anyhow::Result<ProviderResponse> {
        self.do_chat_stream_cancellable(history, tools, sink, None).await
    }

    /// 覆盖：带取消检查点的流式推理（chunk 级安全点，ADR-025 决策 2）
    ///
    /// `cancel` 为进程内取消令牌（RunCancel 提供）：流式消费循环内每 chunk 检查，
    /// 置位时提前 break 并返回部分输出（[`build_partial_response`]）。
    async fn chat_stream_cancellable(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> anyhow::Result<ProviderResponse> {
        self.do_chat_stream_cancellable(history, tools, sink, cancel).await
    }
}

// ── 流式推理实现 ─────────────────────────────────────────

impl GenaiProvider {
    /// 流式推理的内部实现（含 chunk 级取消检查，ADR-025 决策 2）
    ///
    /// 与旧 do_chat_stream 的差异：
    /// 1. 消费循环头检查取消令牌：置位 → break（秒级中断，提前结束流式消费）
    /// 2. break 时用**自行累积**的部分文本/推理组装 [`ProviderResponse`]
    ///    （genai 的 capture 聚合在 StreamEnd 才有值，break 前拿不到）
    /// 3. 部分工具调用丢弃（不完整 = 不成立，防 tool_use/tool_result 配对断裂）
    /// 4. 为已开启的消息组补发 End 事件（TextEnd / ReasonEnd），wire 闭合
    /// 5. 返回 `stop_reason = Other("cancelled")`——run_inner 依令牌判定停止，
    ///    该 stop_reason 仅作日志/断言标识，不参与决策逻辑
    ///
    /// `cancel = None` 时行为与完整路径完全一致（默认退化等价）。
    async fn do_chat_stream_cancellable(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
        cancel: Option<&AtomicBool>,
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

        // 3. 发起流式请求（可中断，ADR-025 决策 2 —— 现场 BUG 修复）
        //    LLM 连接/响应建立期间 `exec_chat_stream` 可能长时间阻塞（流尚未返回），此时
        //    取消令牌无人检查。此处用 select 让「请求就绪」与「取消轮询」竞争，取消命中即
        //    放弃本次请求、返回空的部分结果，由 run_inner 的推理后安全点统一收口为 stopped。
        let mut chat_stream = if let Some(c) = cancel {
            let req_fut = self.client.exec_chat_stream(&self.model, chat_req, Some(&opts));
            tokio::pin!(req_fut);
            loop {
                if c.load(Ordering::Relaxed) {
                    tracing::info!("取消命中：放弃尚未就绪的 LLM 流请求");
                    return Ok(build_partial_response(&StreamAccum::new()));
                }
                let resp = tokio::select! {
                    r = &mut req_fut => r?,
                    _ = tokio::time::sleep(std::time::Duration::from_millis(CHUNK_CANCEL_POLL_MS)) => continue,
                };
                break resp.stream;
            }
        } else {
            self.client
                .exec_chat_stream(&self.model, chat_req, Some(&opts))
                .await?
                .stream
        };

        // 4. 发出 StreamStart
        emit_event(sink, AgentStreamEvent::StreamStart).await;

        // 5. 消费流（chunk 级取消检查 + 部分内容累积器）
        //    状态跟踪与部分累积统一由 StreamAccum 维护（message_id 关联 start/delta/end）
        let mut accum = StreamAccum::new();
        let consume = consume_stream_loop(&mut chat_stream, cancel, &mut accum, sink).await?;

        // 6. 取消路径：部分输出组装（chunk 级 break 提前结束）
        if consume.cancelled {
            // a. 为已开启的消息组补发 End（TextEnd / ReasonEnd；工具组不补 End——
            //    部分工具调用丢弃，wire 上悬空 TOOL_CALL_START/ARGS 属取消的固有形态）
            for ev in build_partial_end_events(&accum) {
                emit_event(sink, ev).await;
            }
            // b. 返回部分 ProviderResponse（Other("cancelled")；成本 0——无 End 无 usage 捕获）
            return Ok(build_partial_response(&accum));
        }

        // 7. 完整路径：从 StreamEnd 聚合 ProviderResponse（在发 End 事件之前提取，因为 whole 需要）
        let end = consume
            .end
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

        // 提取 usage 元数据（ADR-061 计费记录；无捕获时为 None）
        let prompt_tokens = end
            .captured_usage
            .as_ref()
            .and_then(|u| u.prompt_tokens.map(|t| t.max(0) as u64));
        let completion_tokens = end
            .captured_usage
            .as_ref()
            .and_then(|u| u.completion_tokens.map(|t| t.max(0) as u64));

        // 8. 发出各内容的 End 事件（如果曾 Started），TextEnd 携带 whole
        if let Some(msg_id) = &accum.text_message_id {
            emit_event(sink, AgentStreamEvent::TextEnd {
                message_id: msg_id.clone(),
                whole: text.clone(), // 从聚合结果填充完整文本
            })
            .await;
        }
        if let Some(msg_id) = &accum.reason_message_id {
            emit_event(sink, AgentStreamEvent::ReasonEnd {
                message_id: msg_id.clone(),
            })
            .await;
        }
        for id in accum.tool_args_sent.keys() {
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
            model: self.model.clone(),
            prompt_tokens,
            completion_tokens,
        })
    }
}

/// 流式消费累积状态机（do_chat_stream_cancellable 内部 + 单元测试可注入）
///
/// 职责：
/// - 跟踪 message_id 关联（text / reason 用 UUID，tool 用 tool_call_id）
/// - 累积部分文本 / 部分推理（chunk 级 break 时组装部分输出用）
/// - 跟踪工具参数增量发送位置（tool_args_sent：兼作 started 标记）
/// - 转换每个流事件为待发布的 [`AgentStreamEvent`] 列表
pub(crate) struct StreamAccum {
    /// TextStart 时分配的 message_id（None = 尚未见到文本 chunk）
    text_message_id: Option<String>,
    /// ReasonStart 时分配的 message_id（None = 尚未见到推理 chunk）
    reason_message_id: Option<String>,
    /// tool_call_id → 已发送的参数字节数（兼作 started 标记；一个流中可能有多个工具调用）
    tool_args_sent: std::collections::HashMap<String, usize>,
    /// 部分文本累积（Chunk 分支追加）
    partial_text: String,
    /// 部分推理累积（ReasoningChunk 分支追加）
    partial_reasoning: String,
}

impl StreamAccum {
    /// 构造空累积器
    pub(crate) fn new() -> Self {
        Self {
            text_message_id: None,
            reason_message_id: None,
            tool_args_sent: std::collections::HashMap::new(),
            partial_text: String::new(),
            partial_reasoning: String::new(),
        }
    }

    /// 已累积的部分文本（测试 / 部分输出组装用）
    #[cfg(test)]
    pub(crate) fn partial_text(&self) -> &str {
        &self.partial_text
    }

    /// 已累积的部分推理（测试 / 部分输出组装用）
    #[cfg(test)]
    pub(crate) fn partial_reasoning(&self) -> &str {
        &self.partial_reasoning
    }

    /// 文本消息组 ID（已开启时为 Some）
    #[cfg(test)]
    pub(crate) fn text_message_id(&self) -> Option<&str> {
        self.text_message_id.as_deref()
    }

    /// 是否有已开启的工具调用组（部分工具调用丢弃的判定辅助）
    #[cfg(test)]
    pub(crate) fn has_open_tool_group(&self) -> bool {
        !self.tool_args_sent.is_empty()
    }

    /// 处理单个流事件：累积部分内容 + 生成待发布事件（不发布，由调用方 emit）
    ///
    /// 每事件返回 0~2 个事件（首次 chunk 同时返回 Start + Delta）。
    /// genai 的 Start 事件已被我们的 StreamStart 覆盖，不产事件；
    /// End 事件由消费循环单独提取（本方法不处理）。
    pub(crate) fn on_event(&mut self, event: &ChatStreamEvent) -> Vec<AgentStreamEvent> {
        match event {
            ChatStreamEvent::Start => Vec::new(),

            ChatStreamEvent::Chunk(chunk) => {
                // 文本增量累积（break 时组装部分输出用）
                self.partial_text.push_str(&chunk.content);
                let mut events = Vec::new();
                let msg_id = match &self.text_message_id {
                    Some(id) => id.clone(),
                    None => {
                        // 首次见到 text chunk → 分配 message_id + 发 TextStart
                        let id = Uuid::new_v4().to_string();
                        events.push(AgentStreamEvent::TextStart {
                            message_id: id.clone(),
                            meta: None, // 当前始终 None，后续扩展时填充
                        });
                        self.text_message_id = Some(id.clone());
                        id
                    }
                };
                events.push(AgentStreamEvent::TextDelta {
                    message_id: msg_id,
                    delta: chunk.content.clone(),
                });
                events
            }

            ChatStreamEvent::ReasoningChunk(chunk) => {
                // 推理增量累积（DeepSeek thinking mode 多轮回传必需）
                self.partial_reasoning.push_str(&chunk.content);
                let mut events = Vec::new();
                let msg_id = match &self.reason_message_id {
                    Some(id) => id.clone(),
                    None => {
                        let id = Uuid::new_v4().to_string();
                        events.push(AgentStreamEvent::ReasonStart {
                            message_id: id.clone(),
                        });
                        self.reason_message_id = Some(id.clone());
                        id
                    }
                };
                events.push(AgentStreamEvent::ReasonDelta {
                    message_id: msg_id,
                    delta: chunk.content.clone(),
                });
                events
            }

            ChatStreamEvent::ToolCallChunk(chunk) => {
                // 工具调用增量——message_id 直接用 tool_call_id；
                // 只跟踪增量发送位置，**不累积**部分工具调用（取消时一律丢弃）
                let tc = &chunk.tool_call;
                let id = tc.call_id.clone();
                let mut events = Vec::new();

                // 首次见到此 tool_call_id → ToolStart
                if !self.tool_args_sent.contains_key(&id) {
                    self.tool_args_sent.insert(id.clone(), 0);
                    events.push(AgentStreamEvent::ToolStart {
                        message_id: id.clone(),
                        tool_name: tc.fn_name.clone(),
                    });
                }
                // 参数增量——genai 返回累积值，提取本次新增部分
                // 注意：用 as_str() 而非 to_string()，避免 Value::String 的 JSON 二次转义
                let full_args = tc.fn_arguments.as_str().unwrap_or("");
                let prev_len = self.tool_args_sent.get(&id).copied().unwrap_or(0);
                if full_args.len() > prev_len {
                    let delta = full_args[prev_len..].to_string();
                    self.tool_args_sent.insert(id.clone(), full_args.len());
                    events.push(AgentStreamEvent::ToolDelta {
                        message_id: id.clone(),
                        delta,
                    });
                }
                events
            }

            // End / ThoughtSignatureChunk 等其他事件暂不处理（End 由消费循环单独提取）
            _ => Vec::new(),
        }
    }
}

/// 流式消费循环的结果
pub(crate) struct ConsumeResult {
    /// 是否因取消令牌置位而提前 break
    pub(crate) cancelled: bool,
    /// 收到的 End 事件数据（正常流结束时为 Some）
    pub(crate) end: Option<genai::chat::StreamEnd>,
}

/// 取消轮询间隔（毫秒）——仅当流/请求在等待（无数据就绪）时用于周期唤醒重查取消令牌；
/// 数据快速就绪时 select 直接选中数据分支，不引入延迟。150ms 满足秒级中断目标且有更低抖动。
const CHUNK_CANCEL_POLL_MS: u64 = 150;

/// 消费流事件直到流结束或被取消（chunk 级安全点，ADR-025 决策 2）
///
/// 每收到一个事件**前**检查取消令牌：置位 → 提前 break（秒级中断——流式消费提前结束，
/// 后续 chunk 被跳过）。`End` 事件单独提取返回；其余事件经 `accum.on_event` 翻译后
/// 经 sink 增量发布（保持流式体验，不缓冲到流结束）。
///
/// 独立函数便于单元测试注入合成流（genai `ChatStream` 无法从外部构造）。
///
/// 中断性说明（现场 BUG 修复）：流长时间无 chunk（LLM 连接中 / 无首 token / 卡在超时
/// 窗口内）时，`stream.next().await` 会一直阻塞，取消令牌检查只在「下一 chunk 到达后
/// 的循环头」执行 → 停止无法在超时前生效。故用 `tokio::select!` 让「下一个 chunk」与
/// 「取消轮询」竞争：取消命中即使无 chunk 也立即退出（秒级中断不由 chunk 到达驱动）。
pub(crate) async fn consume_stream_loop<S>(
    stream: &mut S,
    cancel: Option<&AtomicBool>,
    accum: &mut StreamAccum,
    sink: &dyn StreamEventSink,
) -> anyhow::Result<ConsumeResult>
where
    S: futures::Stream<Item = std::result::Result<ChatStreamEvent, genai::Error>> + Unpin,
{
    let mut cancelled = false;
    let mut end: Option<genai::chat::StreamEnd> = None;
    loop {
        // ── chunk 级安全点（ADR-025 决策 2）──
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            cancelled = true;
            break;
        }
        // 取下一个 chunk；若传入取消令牌，则用 select 让「chunk 就绪」与「取消轮询」竞争。
        // 取消命中（含数据迟迟不到时）在循环头退出；未命中令牌的轮询唤醒 → continue 不消费流。
        let next = if cancel.is_some() {
            tokio::select! {
                r = stream.next() => r,
                _ = tokio::time::sleep(std::time::Duration::from_millis(CHUNK_CANCEL_POLL_MS)) => continue,
            }
        } else {
            stream.next().await
        };
        let Some(event_res) = next else {
            break; // 流结束（EOF）——End 事件由流/捕获逻辑单独处理
        };
        // chunk 已就绪、处理前再查一次取消（覆盖「chunk 到达瞬间 stop 到达」的秒级中断
        // 窗口——始终先于事件被消费，保证该 chunk 不被当成正常内容落盘）
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            cancelled = true;
            break;
        }
        let event = event_res?;
        match event {
            ChatStreamEvent::End(e) => end = Some(e),
            other => {
                for ev in accum.on_event(&other) {
                    emit_event(sink, ev).await;
                }
            }
        }
    }
    Ok(ConsumeResult { cancelled, end })
}

/// 组装取消路径的部分响应（ADR-025：部分文本/推理保留、工具调用丢弃、成本 0）
///
/// - `stop_reason = Other("cancelled")`：停止判定权在 run_inner 的令牌检查，
///   该值仅作日志/断言标识（新增 StopReason 变体属无效改动）
/// - `tool_calls = vec![]`：部分工具调用一律丢弃（不完整 = 不成立，
///   防 tool_use/tool_result 配对断裂——历史教训：配对断裂触发 LLM API 400）
/// - `cost_usd = 0.0`：break 前无 StreamEnd → 无 usage 捕获（已知限制）
pub(crate) fn build_partial_response(accum: &StreamAccum) -> ProviderResponse {
    ProviderResponse {
        stop_reason: StopReason::Other("cancelled".into()),
        text: if accum.partial_text.is_empty() {
            None
        } else {
            Some(accum.partial_text.clone())
        },
        tool_calls: vec![],
        cost_usd: 0.0,
        reasoning: if accum.partial_reasoning.is_empty() {
            None
        } else {
            Some(accum.partial_reasoning.clone())
        },
        // 取消路径无 usage 捕获：token 记 None（ADR-061 决策 3，不伪造 0 值行）
        model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    }
}

/// 组装取消路径的补发 End 事件（wire 闭合已开启的消息组）
///
/// - 文本组补 `TextEnd { whole: 部分文本 }`（与既有 TextEnd 语义一致）
/// - 推理组补 `ReasonEnd`
/// - 工具组不补 `ToolEnd`——部分工具调用丢弃，不伪造成完整调用
pub(crate) fn build_partial_end_events(accum: &StreamAccum) -> Vec<AgentStreamEvent> {
    let mut events = Vec::new();
    if let Some(msg_id) = &accum.text_message_id {
        events.push(AgentStreamEvent::TextEnd {
            message_id: msg_id.clone(),
            whole: Some(accum.partial_text.clone()),
        });
    }
    if let Some(msg_id) = &accum.reason_message_id {
        events.push(AgentStreamEvent::ReasonEnd {
            message_id: msg_id.clone(),
        });
    }
    events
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
            // ADR-053：用户上传文件引用块——不嵌入内容，转为提示文本引导模型调用 read_file
            // （File 块必须进入上下文，区别于下方被过滤的 Artifact 块）
            ContentBlock::File { path } => ContentPart::Text(format!(
                "[用户附带了文件: {path}，请使用 read_file 工具读取该文件内容后进行分析]"
            )),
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
        model: model.to_string(),
        prompt_tokens: res.usage.prompt_tokens.map(|t| t.max(0) as u64),
        completion_tokens: res.usage.completion_tokens.map(|t| t.max(0) as u64),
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
