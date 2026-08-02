//! 对话消息类型与历史管理
//!
//! 定义 master loop 上下文的基本单元：[`Message`] / [`MessageRole`] / [`ConversationHistory`]。
//! 不依赖任何 provider 库——与 provider（genai）类型间的转换在 provider 层完成（步骤 5）。

use crate::agent::tool::{ContentBlock, ToolCall, ToolResult};

/// 消息角色
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    /// 工具结果消息（某些 provider 的专用角色）
    Tool,
}

/// 对话消息——master loop 上下文的基本单元
///
/// 一条消息的 `content` 可含多个 [`ContentBlock`]（如 Assistant 消息同时有文本和工具调用）。
#[derive(Debug, Clone)]
pub struct Message {
    pub role: MessageRole,
    pub content: Vec<ContentBlock>,
}

impl Message {
    /// 用户纯文本消息
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: vec![ContentBlock::Text { text: text.into() }],
        }
    }

    /// 系统提示
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: vec![ContentBlock::Text { text: text.into() }],
        }
    }

    /// 助手纯文本消息
    pub fn assistant_text(text: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: vec![ContentBlock::Text { text: text.into() }],
        }
    }

    /// 助手工具调用消息（含 ToolUse blocks）
    ///
    /// 将 [`ToolCall`] 列表逐个转换为 [`ContentBlock::ToolUse`]。
    pub fn assistant_tool_use(tool_calls: Vec<ToolCall>) -> Self {
        let content = tool_calls
            .into_iter()
            .map(|tc| ContentBlock::ToolUse {
                id: tc.id,
                name: tc.name,
                input: tc.args,
            })
            .collect();
        Self {
            role: MessageRole::Assistant,
            content,
        }
    }

    /// 工具结果消息
    ///
    /// 由 [`ToolResult`] 构造一个 [`ContentBlock::ToolResult`] 块。
    pub fn tool_result(result: &ToolResult) -> Self {
        Self {
            role: MessageRole::Tool,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: result.tool_use_id.clone(),
                content: result.content.clone(),
                is_error: result.is_error,
            }],
        }
    }
}

/// 完整对话历史——Session 持有，每轮追加
#[derive(Debug, Clone, Default)]
pub struct ConversationHistory {
    pub messages: Vec<Message>,
}

impl ConversationHistory {
    /// 以 system prompt 初始化对话历史
    pub fn new(system_prompt: &str) -> Self {
        let mut history = Self::default();
        history.append(Message::system(system_prompt));
        history
    }

    /// 追加单条消息
    pub fn append(&mut self, msg: Message) {
        self.messages.push(msg);
    }

    /// 批量追加消息
    pub fn extend(&mut self, msgs: impl IntoIterator<Item = Message>) {
        self.messages.extend(msgs);
    }
}
