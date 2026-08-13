//! 对话标题自动生成（ADR-023）
//!
//! 首个 batch 开始时，由大模型根据用户输入生成一个简洁标题，更新 `conversation.title`。
//! 标题生成是旁路动作：不写 `messages` / `tool_executions`，不发 SSE 事件。
//!
//! 实现要点：
//! - 独立标题提示词（不复用主 agent 的 `MASTER_SYSTEM_PROMPT`）
//! - 非流式、无工具调用 `LlmProvider::chat`（从机制上保证「不发 SSE」）
//! - 输出清洗独立为纯函数 [`clean_title`]，便于单测覆盖边界

use crate::agent::provider::LlmProvider;
use crate::shared::schema::chat::{ConversationHistory, Message};

/// 标题生成 system prompt（独立于主 agent 的 `MASTER_SYSTEM_PROMPT`）
const TITLE_SYSTEM_PROMPT: &str = "\
你是一个标题生成助手。请根据用户输入生成一个简洁、准确的对话标题，\
不超过 20 个字。只输出标题本身，不要任何前缀、解释、标点或换行。";

/// 标题最大长度（字符数，安全截断兜底）
const TITLE_MAX_CHARS: usize = 50;

/// 生成对话标题（非流式、无工具，旁路调用）
///
/// 构建只含 system + user 的独立历史，调用 [`LlmProvider::chat`]，
/// 对返回文本做清洗；清洗后为空则返回 `Err`（调用方跳过标题更新）。
pub(crate) async fn generate_title(
    provider: &dyn LlmProvider,
    user_input: &str,
) -> anyhow::Result<String> {
    let mut history = ConversationHistory::new(TITLE_SYSTEM_PROMPT);
    history.append(Message::user(user_input));
    let resp = provider.chat(&history, &[]).await?;
    let title = clean_title(resp.text.as_deref().unwrap_or(""));
    if title.is_empty() {
        anyhow::bail!("标题生成为空");
    }
    Ok(title)
}

/// 清洗模型输出：去首尾空白、去首尾引号、按字符数截断
///
/// 纯函数，便于单测。空输入返回空字符串。
pub(crate) fn clean_title(raw: &str) -> String {
    let mut s = raw.trim();
    // 去首尾成对引号（中英文单双引号、书名号等），可连续剥离多层
    s = s.trim_matches(|c: char| {
        matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’' | '「' | '」' | '『' | '』')
    });
    s = s.trim();
    // 按字符数截断（char-safe，避免切在多字节字符中间）
    s.chars().take(TITLE_MAX_CHARS).collect()
}
