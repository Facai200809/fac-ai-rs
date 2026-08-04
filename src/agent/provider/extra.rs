//! Provider 可复用聊天工具
//!
//! 从 demo 场景中提取的三种常用聊天模式，封装为可直接调用的工具函数：
//! - [`chat_normal`]：单轮普通对话（system + user → text）
//! - [`chat_with_tool`]：带工具调用的对话（自动执行工具并回填结果）
//! - [`chat_with_format`]：结构化输出（json_object 模式 + struct 反射驱动）
//!
//! 这些函数直接使用 genai API，不经过 `LlmProvider` trait，
//! 适用于脚本、CLI 工具等「直接拿结果」的场景。
//!
//! 所有函数需活体 LLM 连接，无法单元测试。
// selfcheck:ignore-coverage

use genai::chat::{
    ChatMessage, ChatOptions, ChatRequest, ChatResponseFormat, Tool,
    ToolCall as GenaiToolCall, ToolResponse as GenaiToolResponse,
};
use genai::Client;
use std::future::Future;

/// 单轮普通对话——发送 system + user，返回模型文本
///
/// 最简聊天模式：无工具、无结构化输出约束，适合一次性问答。
///
/// # 参数
/// - `system`：系统提示（角色设定）
/// - `user_msg`：用户消息
///
/// # 返回
/// 模型的第一条文本回答；模型无文本输出时返回 `None`。
pub async fn chat_normal(
    client: &Client,
    model: &str,
    system: &str,
    user_msg: &str,
) -> anyhow::Result<Option<String>> {
    let req =
        ChatRequest::from_system(system).append_message(ChatMessage::user(user_msg));

    let res = client.exec_chat(model, req, None).await?;
    Ok(res.first_text().map(|s| s.to_string()))
}

/// 带工具调用的对话——自动执行工具并回填结果，返回最终文本
///
/// 封装 master loop 的核心交互模式：reason → tool_use → feedback → reason。
/// 流程：
/// 1. 发送带工具定义的请求
/// 2. 模型发起 tool_call → 通过 `executor` 执行 → 回填 tool_result
/// 3. 模型基于工具结果生成最终回答
///
/// 若模型未发起 tool_call，直接返回当前文本。
///
/// # 参数
/// - `tools`：genai 工具定义列表
/// - `executor`：工具执行闭包，接收 `&ToolCall`，返回工具结果字符串
///
/// # 用法
/// ```ignore
/// let answer = chat_with_tool(
///     &client, model, "你是天气助手", "北京天气？",
///     vec![Tool::new("get_weather").with_schema(json!({...}))],
///     |tc| async { "{\"temp\": 28}".to_string() },
/// ).await?;
/// ```
pub async fn chat_with_tool<F, Fut>(
    client: &Client,
    model: &str,
    system: &str,
    user_msg: &str,
    tools: Vec<Tool>,
    executor: F,
) -> anyhow::Result<Option<String>>
where
    F: Fn(&GenaiToolCall) -> Fut,
    Fut: Future<Output = String>,
{
    // 第一轮：发送带工具定义的请求
    let chat_req = ChatRequest::from_system(system).append_message(ChatMessage::user(user_msg));
    let chat_req = tools
        .into_iter()
        .fold(chat_req, |req, tool| req.append_tool(tool));

    let res = client.exec_chat(model, chat_req, None).await?;
    let text = res.first_text().map(|s| s.to_string());
    let tool_calls: Vec<GenaiToolCall> = res.into_tool_calls();
    
    // 模型未发起 tool_call，直接返回文本
    if tool_calls.is_empty() {
        return Ok(text);
    }

    // 执行所有工具调用
    let mut tool_responses: Vec<GenaiToolResponse> = Vec::with_capacity(tool_calls.len());
    for tc in &tool_calls {
        let content = executor(tc).await;
        tool_responses.push(GenaiToolResponse::from_tool_call(tc, content));
    }

    // 第二轮：回填 tool_use + tool_result，让模型作答
    let chat_req = ChatRequest::from_system(system)
        .append_message(ChatMessage::user(user_msg))
        .append_message(tool_calls)
        .append_messages(tool_responses);

    let res = client.exec_chat(model, chat_req, None).await?;
    Ok(res.first_text().map(|s| s.to_string()))
}

/// 泛型结构化输出——通过 Rust struct 自动构造 JSON 格式 prompt，
/// 配合 provider 的 json_object 模式，返回反序列化后的强类型结果。
///
/// 原理（适配 DeepSeek JSON Output 规范）：
/// 1. 将示例值序列化为 pretty JSON → 嵌入 system prompt 作为格式参考
/// 2. 设置 `response_format = json_object` → 确保输出合法 JSON
/// 3. 将响应文本反序列化为 `T` → 得到强类型结果
///
/// # 参数
/// - `example`：目标类型的示例值，其 JSON 序列化结果会嵌入 prompt
/// - `system_hint`：额外的 system 指令（如角色设定），可选
pub async fn chat_with_format<T>(
    client: &Client,
    model: &str,
    user_msg: &str,
    example: &T,
    system_hint: Option<&str>,
) -> anyhow::Result<T>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    let example_json = serde_json::to_string_pretty(example)?;

    let system = match system_hint {
        Some(hint) => format!(
            "{hint}\n\
             请严格按照以下 JSON 格式返回（字段名、结构必须完全一致）：\n\
             {example_json}\n\
             只返回纯 JSON，不要 markdown 代码块，不要任何解释。"
        ),
        None => format!(
            "请严格按照以下 JSON 格式返回（字段名、结构必须完全一致）：\n\
             {example_json}\n\
             只返回纯 JSON，不要 markdown 代码块，不要任何解释。"
        ),
    };

    let req =
        ChatRequest::from_system(system.as_str()).append_message(ChatMessage::user(user_msg));

    let opts = ChatOptions::default()
        .with_response_format(ChatResponseFormat::JsonMode)
        .with_max_tokens(4096);

    let res = client.exec_chat(model, req, Some(&opts)).await?;
    let text = res
        .first_text()
        .ok_or_else(|| anyhow::anyhow!("模型返回空内容（json_object 模式偶发）"))?;

    // 去除可能的 markdown 包裹后反序列化
    let trimmed = text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    Ok(serde_json::from_str(trimmed)?)
}
