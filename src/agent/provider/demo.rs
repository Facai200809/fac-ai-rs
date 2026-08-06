//! Provider 连通性验证 demo
//!
//! 三个 demo 场景验证 genai 核心能力，由 CLI `mas agent run` 调用：
//! - [`run_chat_demo`]：流式对话（验证 streaming 连通性）
//! - [`run_tool_demo`]：tool calling 闭环（验证 reason → tool → feedback）
//! - [`run_structured_demo`]：结构化输出（验证 json_object 模式）
//!
//! demo 函数直接使用 genai API 和 `extra` 模块的可复用工具，
//! 不经过 `LlmProvider` trait。
//!
//! 所有函数需活体 LLM 连接，无法单元测试。
// selfcheck:ignore-coverage
// selfcheck:ignore-println
// demo 的 println! 为 CLI 验证输出（coding-rule.md §3 豁免），非日志用途。

use super::extra::{chat_with_format, chat_with_tool};

use genai::chat::printer::{print_chat_stream, PrintChatStreamOptions};
use genai::chat::{ChatMessage, ChatOptions, ChatRequest, ChatResponseFormat, Tool};
use genai::Client;
use serde_json::json;

/// Demo 1: 流式 chat —— 验证基本连通性 + streaming
///
/// 发送一条简单的 Rust 编程问题，使用 genai 内置打印器展示流式输出。
pub async fn run_chat_demo(client: &Client, model: &str) -> anyhow::Result<()> {
    println!("=== Demo 1: 流式 Chat（model: {model}）===\n");

    let chat_req = ChatRequest::from_system("你是一个 Rust 编程助手，请简洁回答。")
        .append_message(ChatMessage::user("用三句话介绍 Rust 的所有权系统。"));

    let chat_res = client.exec_chat_stream(model, chat_req, None).await?;

    // 使用 genai 内置打印器展示流式输出
    let opts = PrintChatStreamOptions::from_print_events(false);
    print_chat_stream(chat_res, Some(&opts)).await?;

    Ok(())
}

/// Demo 2: tool calling —— 注册 get_weather 工具，验证完整闭环
///
/// 流程：模型发起 ToolCall → demo 返回 mock 天气数据 → 模型基于结果作答。
/// 验证 master loop 的核心交互模式：reason → tool_use → feedback → reason。
/// 内部调用 `extra::chat_with_tool`，executor 闭包返回 mock 数据并打印中间步骤。
pub async fn run_tool_demo(client: &Client, model: &str) -> anyhow::Result<()> {
    println!("=== Demo 2: Tool Calling（model: {model}）===\n");

    let weather_tool = Tool::new("get_weather")
        .with_description("查询指定城市的天气")
        .with_schema(json!({
            "type": "object",
            "properties": {
                "city": {
                    "type": "string",
                    "description": "城市名称，如：北京、上海"
                }
            },
            "required": ["city"]
        }));

    let result = chat_with_tool(
        client,
        model,
        "你是一个天气助手。当用户询问天气时，必须调用 get_weather 工具获取信息。",
        "北京今天天气怎么样？",
        vec![weather_tool],
        |tc| {
            let name = tc.fn_name.clone();
            let args = tc.fn_arguments.clone();
            async move {
                println!(">> 模型调用工具: {name}({args})");
                json!({
                    "city": "北京",
                    "temperature": "28°C",
                    "weather": "晴",
                    "humidity": "45%"
                })
                .to_string()
            }
        },
    )
    .await?;

    println!("\n模型回答：{}", result.unwrap_or_else(|| "（无文本回答）".to_string()));
    Ok(())
}

/// Demo 3: structured output —— json_object 模式 + 泛型 struct 驱动
///
/// 同一个「生成学习计划」任务，两条路径都使用 json_object 模式：
/// - 路径 A：手写 system prompt + `ChatResponseFormat::JsonMode`
/// - 路径 B：`extra::chat_with_format::<StudyPlan>` —— 传入示例 struct，自动构造 prompt
pub async fn run_structured_demo(client: &Client, model: &str) -> anyhow::Result<()> {
    println!("=== Demo 3: Structured Output（model: {model}）===\n");

    let user_msg = "帮我制定一个 3 天学会 Rust 基础的计划。";

    // ── 路径 A: JsonMode (json_object) + 手写 prompt ──
    println!("── 路径 A: json_object 模式 + 手写 prompt ──\n");
    let system_prompt = "你是一个 Rust 学习规划助手。\
        请严格按以下 JSON 示例格式返回（字段名、结构必须完全一致）：\n\
        {\n  \"title\": \"3 天 Rust 入门计划\",\n  \"days\": [\n    \
        { \"day\": 1, \"goal\": \"环境搭建与基础语法\", \
        \"topics\": [\"安装 Rust\", \"cargo 基本用法\", \"变量与类型\"] }\n  ]\n}\n\
        注意：只返回纯 JSON，不要 markdown 代码块，不要任何解释。";

    let opts_a = ChatOptions::default()
        .with_response_format(ChatResponseFormat::JsonMode)
        .with_max_tokens(4096);

    let req_a =
        ChatRequest::from_system(system_prompt).append_message(ChatMessage::user(user_msg));

    match client.exec_chat(model, req_a, Some(&opts_a)).await {
        Ok(res) => print_structured_result("手写 prompt", res.first_text().unwrap_or("")),
        Err(e) => println!("  [错误] 手写 prompt 路径请求失败: {e}\n"),
    }

    // ── 路径 B: chat_with_format::<StudyPlan>（struct 反射驱动） ──
    println!("── 路径 B: chat_with_format::<StudyPlan>（struct 反射驱动）──\n");
    let example = StudyPlan {
        title: "示例计划标题".to_string(),
        days: vec![StudyDay {
            day: 1,
            goal: "示例当日目标".to_string(),
            topics: vec!["主题A".to_string(), "主题B".to_string()],
        }],
    };

    match chat_with_format(client, model, user_msg, &example, Some("你是一个 Rust 学习规划助手。"))
        .await
    {
        Ok(plan) => {
            println!("  [chat_with_format] 反序列化成功");
            println!("  [chat_with_format] title: {}", plan.title);
            println!("  [chat_with_format] days 数量: {}", plan.days.len());
            for (i, day) in plan.days.iter().enumerate() {
                println!(
                    "  [chat_with_format]   day[{}]: day={}, goal=\"{}\", topics={} 个",
                    i + 1,
                    day.day,
                    day.goal,
                    day.topics.len()
                );
            }
        }
        Err(e) => println!("  [错误] chat_with_format 路径失败: {e}\n"),
    }

    Ok(())
}

// ── Demo 辅助类型与函数 ────────────────────────────────────

/// 学习计划（Demo 3 struct 驱动结构化输出的示例类型）
#[derive(serde::Serialize, serde::Deserialize, Debug)]
struct StudyPlan {
    title: String,
    days: Vec<StudyDay>,
}

/// 单日学习计划
#[derive(serde::Serialize, serde::Deserialize, Debug)]
struct StudyDay {
    day: u32,
    goal: String,
    topics: Vec<String>,
}

/// 打印结构化输出对比结果
fn print_structured_result(label: &str, text: &str) {
    let trimmed = text.trim();
    let has_markdown = trimmed.starts_with("```");

    // 尝试去掉 markdown 包裹后解析
    let json_text = trimmed
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let parse_result = serde_json::from_str::<serde_json::Value>(json_text);

    println!("  [{label}] 原始输出长度: {} 字符", text.len());
    println!(
        "  [{label}] 包含 markdown 包裹: {}",
        if has_markdown { "是" } else { "否" }
    );

    match &parse_result {
        Ok(v) => {
            println!("  [{label}] JSON 解析: 成功");
            if let Some(title) = v.get("title").and_then(|t| t.as_str()) {
                println!("  [{label}] title: {title}");
            }
            if let Some(days) = v.get("days").and_then(|d| d.as_array()) {
                println!("  [{label}] days 数量: {}", days.len());
                for (i, day) in days.iter().enumerate() {
                    let goal = day.get("goal").and_then(|g| g.as_str()).unwrap_or("?");
                    let topics = day
                        .get("topics")
                        .and_then(|t| t.as_array())
                        .map(|t| t.len())
                        .unwrap_or(0);
                    println!("  [{label}]   day[{}]: goal=\"{goal}\", topics={topics} 个", i + 1);
                }
            }
        }
        Err(e) => {
            println!("  [{label}] JSON 解析: 失败 ({e})");
        }
    }

    // 显示原始输出预览（前 300 字符）
    let preview: String = text.chars().take(300).collect();
    println!("  [{label}] 预览:\n{preview}\n");
}
