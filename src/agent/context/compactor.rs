//! 上下文压缩器——Token 预估 + LLM 摘要压缩
//!
//! 替代旧的滑动窗口裁剪（`trim_to_window`），从根本上消除 tool_call / tool_result
//! 配对断裂问题。
//!
//! ## 策略（用户决策 2026-08-08）
//!
//! - **触发条件**：每 turn 结束后预估整个 `session.history` 的 token 数，
//!   超过 `compaction_threshold`（默认 400K）时触发压缩。
//! - **预估函数**：纯本地计算，不调接口。中英文分开——ASCII 字符按 ~0.25 token/char
//!   估算（4 字符 ≈ 1 token），非 ASCII（中日韩等）按 ~0.7 token/char 估算。
//!   宁大勿小（此估值不作计费依据）。
//! - **压缩方式**：调 LLM 把整个历史浓缩为一条 system 消息，然后带上最新的
//!   一条 user 消息。压缩后 history 变为 `[system(摘要), user(最新输入)]`。
//! - **幂等**：压缩完在 session 上打标记，同一 session 不会在下一 turn 重复触发
//!   直到新消息再次积累到阈值。

use crate::agent::provider::{LlmProvider, ProviderResponse};
use crate::shared::schema::chat::{
    ContentBlock, ConversationHistory, Message, MessageRole,
};

/// Token 预估阈值默认值（400K）
pub const DEFAULT_COMPACTION_THRESHOLD: usize = 400_000;

/// 预估一段文本的 token 数（宁大勿小，不作计费依据）
///
/// 估算规则：
/// - ASCII 字符（U+0000~U+007F）：4 字符 ≈ 1 token → 0.25 token/char
/// - 非 ASCII 字符（中日韩等）：每字符 ~0.7 token（BPE 分词通常 1 CJK 字 = 1~2 token）
///
/// 此函数只用于判断是否触发压缩，**不参与计费**。
pub fn estimate_tokens(text: &str) -> usize {
    let mut ascii_chars: usize = 0;
    let mut non_ascii_chars: usize = 0;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii_chars += 1;
        } else {
            non_ascii_chars += 1;
        }
    }
    // ASCII: 4 chars ≈ 1 token → ceil(ascii_chars / 4)
    let ascii_tokens = (ascii_chars + 3) / 4;
    // Non-ASCII: ~0.7 token/char → ceil(non_ascii_chars * 7 / 10)
    let non_ascii_tokens = (non_ascii_chars * 7 + 9) / 10;
    ascii_tokens + non_ascii_tokens
}

/// 预估整条消息的 token 数（含 role 标签开销 + 所有 content blocks）
pub fn estimate_message_tokens(msg: &Message) -> usize {
    // 每条消息固定开销（role 标签 + 结构标记）≈ 4 token
    const MSG_OVERHEAD: usize = 4;
    let mut total = MSG_OVERHEAD;
    for block in &msg.content {
        total += estimate_content_block_tokens(block);
    }
    total
}

/// 预估单个 content block 的 token 数
fn estimate_content_block_tokens(block: &ContentBlock) -> usize {
    match block {
        ContentBlock::Text { text } => estimate_tokens(text),
        ContentBlock::ToolUse { id, name, input } => {
            // id + name + JSON serialized input
            let json_str = serde_json::to_string(input).unwrap_or_default();
            estimate_tokens(id) + estimate_tokens(name) + estimate_tokens(&json_str) + 8 // 结构开销
        }
        ContentBlock::ToolResult {
            tool_use_id,
            content,
            ..
        } => estimate_tokens(tool_use_id) + estimate_tokens(content) + 4,
        // 推理内容也计入 token 估算（压缩决策需要准确计量）
        ContentBlock::Reasoning { reasoning } => estimate_tokens(reasoning),
        // 产物路径极短，按文本估算即可（ADR-028 决策 6：不进 LLM 上下文，仅 token 预估）
        ContentBlock::Artifact { path, .. } => estimate_tokens(path),
        // 文件引用仅路径 + 提示文本，按文本估算（ADR-053）
        ContentBlock::File { path } => estimate_tokens(path),
    }
}

/// 预估整个对话历史的 token 数
pub fn estimate_history_tokens(history: &ConversationHistory) -> usize {
    history
        .messages
        .iter()
        .map(estimate_message_tokens)
        .sum()
}

/// 检查是否需要压缩
pub fn needs_compaction(history: &ConversationHistory, threshold: usize) -> bool {
    estimate_history_tokens(history) > threshold
}

/// 按 char 边界安全截断文本到指定字节上限
///
/// 超过 `max_bytes` 时在安全边界截断，前后包裹 `prefix` / `suffix`。
/// 未超过则原样返回 `format!("{prefix}{text}{suffix}")`。
pub(crate) fn truncate_text(text: &str, max_bytes: usize, prefix: &str, suffix: &str) -> String {
    if text.len() <= max_bytes {
        return format!("{prefix}{text}{suffix}");
    }
    // 向前回退到 char 边界
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{prefix}{}...{suffix}", &text[..end])
}

/// 将整段历史序列化为 LLM 可读的纯文本摘要输入
///
/// 格式：每条消息一行 `[role] content...`，跳过首条 system（摘要 prompt 自带角色定义）。
pub(crate) fn serialize_history_for_summary(history: &ConversationHistory) -> String {
    let mut lines = Vec::new();
    let skip_first_system = history
        .messages
        .first()
        .map(|m| matches!(m.role, MessageRole::System))
        .unwrap_or(false);

    for (i, msg) in history.messages.iter().enumerate() {
        if i == 0 && skip_first_system {
            continue;
        }
        let role = match msg.role {
            MessageRole::System => "system",
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::Tool => "tool",
        };
        for block in &msg.content {
            let text = match block {
                ContentBlock::Text { text } => text.clone(),
                ContentBlock::ToolUse { name, input, .. } => {
                    format!("[调用工具 {name}，参数: {}]", serde_json::to_string(input).unwrap_or_default())
                }
                ContentBlock::ToolResult { content, is_error, .. } => {
                    if *is_error {
                        format!("[工具错误: {content}]")
                    } else {
                        // 截断超长工具结果，只保留前 500 字符（按 char 边界安全截断）
                        truncate_text(content, 500, "[工具结果: ", "]")
                    }
                }
                // 推理内容跳过——不参与摘要生成
                ContentBlock::Reasoning { .. } => continue,
                // 产物路径不进摘要输入（ADR-028 决策 6）
                ContentBlock::Artifact { .. } => continue,
                // 文件引用：把路径作为提示写入摘要，保留文件引用语义（ADR-053）
                ContentBlock::File { path } => {
                    format!("[用户附带了文件: {path}]")
                }
            };
            // 截断超长单行（避免单条消息过长，按 char 边界安全截断）
            let truncated = truncate_text(&text, 2000, "", "...(已截断)");
            lines.push(format!("[{role}] {truncated}"));
        }
    }
    lines.join("\n")
}

/// 提取最后一条 user 消息（压缩后保留）
pub(crate) fn extract_last_user_message(history: &ConversationHistory) -> Option<Message> {
    history.messages.iter().rev().find_map(|m| {
        if matches!(m.role, MessageRole::User) {
            Some(m.clone())
        } else {
            None
        }
    })
}

/// 执行上下文压缩——调 LLM 把历史浓缩为摘要 + 最新 user 消息
///
/// 返回 `(压缩后的 ConversationHistory, 摘要文本)`。
///
/// 压缩后的 history 为 `[system(base_prompt), user(最新输入)]`，摘要单独返回
/// 由调用方存储到 `Session.compaction_summary`（不能拼进 system 消息——
/// ContextBuilder 每轮覆盖 system 消息会导致摘要在下一 turn 丢失）。
///
/// `prior_summary`：上一次压缩生成的摘要（`session.compaction_summary`），需纳入本次
/// 压缩输入，防止多轮压缩历史连续性断裂（ADR-052 决策 4）。它此前不在 `history` 中：
/// 旧摘要在 `compaction_summary` 而非 system 消息，故须经本参数显式补位。
/// `provider`：用于生成摘要的 LLM（通常与主推理 Provider 相同）。
/// `base_prompt`：原始 system prompt 的角色定义部分，作为压缩后 history 的首条 system 消息。
pub async fn compact_history(
    history: &ConversationHistory,
    provider: &dyn LlmProvider,
    base_prompt: &str,
    prior_summary: Option<&str>,
) -> anyhow::Result<(ConversationHistory, String)> {
    let last_user = extract_last_user_message(history);
    let serialized = serialize_history_for_summary(history);

    // 若存在上次摘要，作为独立前置段落拼入 LLM 摘要输入，再接（序列化后的）后续对话
    // （history[0] 是 system(base)，serialize 会跳过；上次摘要在 compaction_summary、
    //   不同步在 system 里，须单独在此补位承接）
    let summary_input = match prior_summary {
        Some(prev) => format!(
            "--- 此前已摘要的历史 ---\n{prev}\n--- 摘要之后的对话 ---\n{serialized}"
        ),
        None => serialized,
    };

    let summary_prompt = format!(
        r#"你是一个对话摘要助手。请将以下对话历史浓缩为一条简洁的 system 消息，保留：
1. 用户的完整意图和任务目标
2. 已完成的关键工作和得出的重要结论
3. 未完成的子任务和下一步计划
4. 关键的技术细节、数据、URL（如有）

要求：中文回答，不超过 2000 字，直接输出摘要内容（不要加"摘要："等前缀）。

--- 对话历史 ---
{summary_input}
--- 历史结束 ---"#
    );

    let summary_msg = Message::user(summary_prompt);
    let req_history = ConversationHistory {
        messages: vec![Message::system(
            "你是一个对话摘要助手，请按要求生成摘要。",
        ), summary_msg],
    };

    let resp: ProviderResponse = provider
        .chat(&req_history, &[])
        .await?;

    let summary_text = resp.text.unwrap_or_default();

    // 组装压缩后的 history：system(base_prompt) + 最新 user 消息
    // 摘要单独返回，由调用方存入 Session.compaction_summary
    let compacted_system = Message::system(base_prompt.to_string());

    let mut new_messages = vec![compacted_system];
    if let Some(user_msg) = last_user {
        new_messages.push(user_msg);
    }

    Ok((ConversationHistory { messages: new_messages }, summary_text))
}
