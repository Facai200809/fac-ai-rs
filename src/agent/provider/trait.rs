//! Provider trait 与统一返回类型定义
//!
//! [`LlmProvider`] trait 是 LLM 推理的统一接口；LoopEngine 面向此 trait 编程，
//! 不绑定 genai 或任何特定 provider。
//! [`ProviderResponse`] 是 Provider 执行一次推理后的统一返回。
//! 消息领域的共享类型（`Message` / `ToolCall` / `ConversationHistory`）
//! 在 `shared::schema::chat`，工具规格 [`ToolSpec`] 在 `agent::tool`。
//!
//! 测试覆盖在 `src/test/unit/provider.rs`（经 `crate::agent::provider::*` re-export 引用）。
// selfcheck:ignore-coverage

use crate::agent::tool::ToolSpec;
use crate::shared::schema::chat::{ContentBlock, ConversationHistory, Message, MessageRole, ToolCall};
use crate::shared::schema::stream::AgentStreamEvent;

/// LLM 推理的停止原因
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// 模型主动结束（输出最终文本回答）
    EndTurn,
    /// 模型请求调用工具
    ToolUse,
    /// 达到最大 token 数
    MaxTokens,
    /// 其他停止原因（provider 特定）
    Other(String),
}

/// Provider 执行一次推理后的统一返回
#[derive(Debug, Clone)]
pub struct ProviderResponse {
    /// 停止原因
    pub stop_reason: StopReason,

    /// 模型输出的文本内容
    ///
    /// `EndTurn` 时必有；`ToolUse` / `MaxTokens` 时若有（正文+工具调用同响应、
    /// 截断/部分输出）同样保留并随消息落库，不丢弃。
    pub text: Option<String>,

    /// 模型请求的工具调用（`ToolUse` 时有值）
    pub tool_calls: Vec<ToolCall>,

    /// 本次推理消耗的成本（美元）
    pub cost_usd: f64,

    /// 推理内容（如 DeepSeek thinking mode 的 reasoning_content）
    ///
    /// 多轮对话中必须原样回传给 API（DeepSeek 要求），否则返回 400。
    /// 存入 Assistant 消息的 [`ContentBlock::Reasoning`] 块，持久化到 DB。
    pub reasoning: Option<String>,

    /// 实际请求的模型名（计费记录用；ADR-061）
    pub model: String,

    /// 输入 token 数（provider usage 元数据；None = 未捕获，如取消路径）
    pub prompt_tokens: Option<u64>,

    /// 输出 token 数（provider usage 元数据；None = 未捕获，如取消路径）
    pub completion_tokens: Option<u64>,
}

impl ProviderResponse {
    /// 转为 Assistant Message 追加到 history
    ///
    /// `EndTurn` 时生成纯文本助手消息；其他情况生成工具调用消息。
    /// 若含 reasoning，则在内容块最前面插入 [`ContentBlock::Reasoning`]。
    /// LoopEngine 负责在调用前判断 `stop_reason`，此方法仅做消息包装。
    pub fn to_message(&self) -> Message {
        let mut content: Vec<ContentBlock> = Vec::new();

        // 推理内容（如有）——放在最前面，与 API 响应顺序一致
        if let Some(reasoning) = &self.reasoning {
            if !reasoning.is_empty() {
                content.push(ContentBlock::Reasoning {
                    reasoning: reasoning.clone(),
                });
            }
        }

        if self.stop_reason == StopReason::EndTurn {
            content.push(ContentBlock::Text {
                text: self.text.as_deref().unwrap_or("").to_string(),
            });
        } else {
            // 正文 + 工具调用可共存（模型同响应的正文流 + ToolUse）：
            // 流式正文在 ToolUse 轮不得被丢弃，否则前端可见正文、落库后消失
            // （历史 BUG：DB 只剩 finish 物化摘要，真实正文被吞）。
            if let Some(text) = &self.text {
                if !text.is_empty() {
                    content.push(ContentBlock::Text {
                        text: text.clone(),
                    });
                }
            }
            for tc in &self.tool_calls {
                content.push(ContentBlock::ToolUse {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    input: tc.args.clone(),
                });
            }
        }

        Message {
            role: MessageRole::Assistant,
            content,
            batch: None,
            turn: None,
        }
    }
}

// ════════════════════════════════════════════════════════════════
// StreamEventSink trait（流式事件输出接口）
// ════════════════════════════════════════════════════════════════

/// 流式事件输出接口——Provider 在消费 LLM 流式响应时调用它发布事件
///
/// 实现方负责：
/// 1. 维护传输元信息（conversation_id / session_id / batch / turn / sequence）
/// 2. 将 [`AgentStreamEvent`] 编码为 AG-UI wire 事件
///    （[`AguiEnvelope`](crate::shared::schema::agui::AguiEnvelope)，ADR-007）并发布到目标通道
///
/// # 两种实现
/// - `RedisStreamSink`：发布到 redis pub/sub（生产环境，步骤 4 实现）
/// - [`NoopSink`](crate::agent::provider::NoopSink)：丢弃所有事件（测试 / 纯内存模式）
///
/// batch / turn 由 LoopEngine 在每轮推理前通过 `set_coord()` 更新（ADR-006 二维坐标）。
#[async_trait::async_trait]
pub trait StreamEventSink: Send + Sync {
    /// 发布一个流式事件
    ///
    /// 实现方应将 event 编码为 AG-UI wire 事件
    /// （[`AguiEnvelope`](crate::shared::schema::agui::AguiEnvelope)）后发布。
    /// 发布失败不应 panic——返回 Err 让 Provider 决定是否中断（通常仅 warn）。
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()>;

    /// 更新当前推理坐标（批次 + 轮次，LoopEngine 每轮推理前调用）
    ///
    /// 默认空实现——`NoopSink` 不需要维护状态。
    fn set_coord(&self, _batch: usize, _turn: usize) {}

    /// turn 已落库提交后的回调——清空当前单 turn 事件流（ADR-049）
    ///
    /// LoopEngine 在 `persist_step`（checkpoint 落库）**之后**调用，用于删除
    /// 当前 turn 的未落盘事件流（该 turn 已落库，不再属于"未落盘部分"）。
    /// 默认空实现——`NoopSink`（纯内存模式）无 Redis 事件流。
    async fn clear_current_turn(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

// ════════════════════════════════════════════════════════════════
// LlmProvider trait（LLM 推理统一接口）
// ════════════════════════════════════════════════════════════════

/// LLM Provider 统一接口
///
/// LoopEngine 面向此 trait 编程，不绑定 genai 或任何特定 provider。
///
/// 流式输出通过 [`chat_stream`](Self::chat_stream) 方法实现：
/// 消费流式 chunk 时经 [`StreamEventSink`] 发布事件，
/// 流结束后返回完整的 [`ProviderResponse`]，LoopEngine 照常决策。
#[async_trait::async_trait]
pub trait LlmProvider: Send + Sync {
    /// 执行一次推理（非流式，完整返回）
    ///
    /// - `history`：完整对话历史（含 system prompt）
    /// - `tools`：可用工具规格（注入 LLM 的 tools 参数）
    ///
    /// 返回 [`ProviderResponse`]（文本 / 工具调用 / 成本）
    async fn chat(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
    ) -> anyhow::Result<ProviderResponse>;

    /// 执行一次流式推理
    ///
    /// 行为与 [`chat()`](Self::chat) 完全一致——返回完整的 [`ProviderResponse`]——
    /// 区别在于消费流式 chunk 时通过 `sink` 发布事件：
    ///
    /// 1. 调用 LLM 的流式 API（如 genai `exec_chat_stream`）
    /// 2. 每收到 chunk → 转换为 [`AgentStreamEvent`] → `sink.emit(event)`
    /// 3. 流结束后聚合所有 chunk 为完整的 [`ProviderResponse`] 返回
    ///
    /// `sink` 由 LoopEngine 传入（持有 conversation_id / session_id 等元信息）。
    ///
    /// # 默认实现
    /// 调用 [`chat()`](Self::chat)，不发布任何事件——
    /// 用于不支持流式的 Provider 或测试 Mock。
    async fn chat_stream(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
    ) -> anyhow::Result<ProviderResponse> {
        // 默认实现：退化为非流式
        let _ = sink; // 抑制 unused 警告
        self.chat(history, tools).await
    }

    /// 带取消检查点的流式推理（ADR-025 决策 2 chunk 级安全点）
    ///
    /// `cancel` 为进程内取消令牌（[`crate::agent::cancel::RunCancel`] 提供）：
    /// 流式消费循环内每 chunk 检查，置位时提前 break 并返回部分输出
    /// （[`ProviderResponse`]：`stop_reason = Other("cancelled")` + 已累积的部分文本/推理，
    /// 部分工具调用一律丢弃——防 tool_use/tool_result 配对断裂）。
    ///
    /// 默认实现退化为 [`chat_stream`](Self::chat_stream)——不支持的 Provider /
    /// 测试 Mock 不受影响；仅 GenaiProvider 覆盖实现 chunk 级检查。
    async fn chat_stream_cancellable(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> anyhow::Result<ProviderResponse> {
        let _ = cancel; // 默认实现不使用令牌（退化路径无 chunk 级安全点）
        self.chat_stream(history, tools, sink).await
    }
}
