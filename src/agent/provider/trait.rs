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
use crate::shared::schema::chat::{ConversationHistory, Message, ToolCall};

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

    /// 模型输出的文本内容（`EndTurn` 时有值）
    pub text: Option<String>,

    /// 模型请求的工具调用（`ToolUse` 时有值）
    pub tool_calls: Vec<ToolCall>,

    /// 本次推理消耗的成本（美元）
    pub cost_usd: f64,
}

impl ProviderResponse {
    /// 转为 Assistant Message 追加到 history
    ///
    /// `EndTurn` 时生成纯文本助手消息；其他情况生成工具调用消息。
    /// LoopEngine 负责在调用前判断 `stop_reason`，此方法仅做消息包装。
    pub fn to_message(&self) -> Message {
        if self.stop_reason == StopReason::EndTurn {
            Message::assistant_text(self.text.as_deref().unwrap_or(""))
        } else {
            Message::assistant_tool_use(self.tool_calls.clone())
        }
    }
}

/// LLM Provider 统一接口
///
/// LoopEngine 面向此 trait 编程，不绑定 genai 或任何特定 provider。
/// 流式输出（streaming）不纳入 trait——master loop 需要完整响应后才决策，
/// 流式只是 UX 优化，可在 Provider 层内部处理流式并在返回时给完整结果。
#[async_trait::async_trait]
pub trait LlmProvider: Send + Sync {
    /// 执行一次推理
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
}
