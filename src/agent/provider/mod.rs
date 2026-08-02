//! LLM Provider 适配层（基于 genai）
//!
//! 将 genai 多 provider 能力聚拢在此模块。agent 其他模块只通过本模块
//! 入口函数调用，不直接依赖 genai 类型。未来抽 LlmProvider trait 时，
//! 改动收敛在本模块内。

use crate::shared::config::loader::LlmConfig;
use genai::adapter::AdapterKind;
use genai::chat::printer::{print_chat_stream, PrintChatStreamOptions};
use genai::chat::{
    ChatMessage, ChatOptions, ChatRequest, ChatResponseFormat, Tool, ToolCall, ToolResponse,
};
use genai::resolver::{AuthData, Endpoint};
use genai::{Client, ModelIden, ServiceTarget};
use serde_json::json;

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
pub fn build_client(cfg: &LlmConfig) -> anyhow::Result<Client> {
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

// ── Demo 类型（structured output 示例）────────────────────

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

// ── Demo 函数 ──────────────────────────────────────────────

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
pub async fn run_tool_demo(client: &Client, model: &str) -> anyhow::Result<()> {
    println!("=== Demo 2: Tool Calling（model: {model}）===\n");

    // 定义工具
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

    let chat_req = ChatRequest::from_system(
        "你是一个天气助手。当用户询问天气时，必须调用 get_weather 工具获取信息。",
    )
    .append_message(ChatMessage::user("北京今天天气怎么样？"))
    .append_tool(weather_tool);

    // ── 第一轮：发送带工具的请求，等待模型发起 tool_call ──
    println!(">> 第一轮：发送带工具的请求\n");
    let res = client.exec_chat(model, chat_req, None).await?;
    println!("stop_reason: {:?}\n", res.stop_reason);

    let tool_calls: Vec<ToolCall> = res.into_tool_calls();
    if tool_calls.is_empty() {
        println!("（模型未发起 tool call，可能不支持工具调用或未触发）");
        return Ok(());
    }

    // 打印模型发起的工具调用
    for tc in &tool_calls {
        println!(">> 模型调用工具: {}({})", tc.fn_name, tc.fn_arguments);
    }

    // 执行工具（mock 数据）
    let mock_result = json!({
        "city": "北京",
        "temperature": "28°C",
        "weather": "晴",
        "humidity": "45%"
    })
    .to_string();

    let tool_responses: Vec<ToolResponse> = tool_calls
        .iter()
        .map(|tc| ToolResponse::from_tool_call(tc, mock_result.clone()))
        .collect();

    // ── 第二轮：把 tool_use(assistant) + tool_result(tool) 回填，让模型作答 ──
    println!("\n>> 第二轮：回填工具结果，等待模型作答\n");

    let chat_req = ChatRequest::from_system("你是一个天气助手。")
        .append_message(ChatMessage::user("北京今天天气怎么样？"))
        .append_message(tool_calls) // Vec<ToolCall> → assistant tool_use message
        .append_messages(tool_responses); // Vec<ToolResponse> → tool result messages

    let res = client.exec_chat(model, chat_req, None).await?;
    println!("模型回答：");
    println!("{}", res.first_text().unwrap_or("（无文本回答）"));

    Ok(())
}

/// Demo 3: structured output —— json_object 模式 + 泛型 struct 驱动
///
/// 同一个「生成学习计划」任务，两条路径都使用 DeepSeek 的 json_object 模式：
/// - 路径 A：手写 system prompt + `ChatResponseFormat::JsonMode`
/// - 路径 B：`chat_with_format::<StudyPlan>` —— 传入示例 struct，自动构造 prompt
///
/// 对比维度：JSON 是否可解析、字段完整性、是否带 markdown 包裹、内容质量。
/// 验证目标：json_object 模式 + struct 反射驱动的可行性与效果。
pub async fn run_structured_demo(client: &Client, model: &str) -> anyhow::Result<()> {
    println!("=== Demo 3: Structured Output（model: {model}）===\n");

    let user_msg = "帮我制定一个 3 天学会 Rust 基础的计划。";

    // ── 路径 A: JsonMode (json_object) + 手写 prompt ──
    //
    // DeepSeek 支持 response_format={'type':'json_object'}（对应 genai 的 JsonMode），
    // 但不支持 json_schema 类型。prompt 中必须包含 "json" 字样和格式示例。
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
    //
    // 传入一个 StudyPlan 示例值，函数自动序列化为 JSON 嵌入 prompt，
    // 同时设置 json_object 模式，返回反序列化后的强类型结果。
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

// ── 泛型结构化输出 ─────────────────────────────────────────

/// 泛型结构化输出：通过 Rust struct 自动构造 JSON 格式 prompt，
/// 配合 provider 的 json_object 模式，返回反序列化后的强类型结果。
///
/// 原理（适配 DeepSeek JSON Output 规范）：
/// 1. 将示例值序列化为 pretty JSON → 嵌入 system prompt 作为格式参考
/// 2. 设置 `response_format = json_object` → 确保输出合法 JSON
/// 3. 将响应文本反序列化为 `T` → 得到强类型结果
///
/// Rust 没有运行时反射，通过 `serde::Serialize` 实现「struct → JSON 示例」
/// 的自动生成。调用方只需定义 struct 并传入一个示例值。
///
/// # 参数
/// - `example`：目标类型的示例值，其 JSON 序列化结果会嵌入 prompt
/// - `system_hint`：额外的 system 指令（如角色设定），可选
///
/// # 用法
/// ```ignore
/// #[derive(serde::Serialize, serde::Deserialize)]
/// struct Weather { city: String, temp: i32 }
/// let example = Weather { city: "北京".into(), temp: 25 };
/// let result: Weather = chat_with_format(client, model, "查天气", &example, None).await?;
/// ```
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
    // 将示例值序列化为 pretty JSON，作为格式参考嵌入 prompt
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

    // json_object 模式确保 provider 输出合法 JSON（DeepSeek/OpenAI 均支持）
    let opts = ChatOptions::default()
        .with_response_format(ChatResponseFormat::JsonMode)
        .with_max_tokens(4096);

    let res = client.exec_chat(model, req, Some(&opts)).await?;
    let text = res
        .first_text()
        .ok_or_else(|| anyhow::anyhow!("模型返回空内容（DeepSeek json_object 模式偶发）"))?;

    // 去除可能的 markdown 包裹后反序列化
    let trimmed = text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    Ok(serde_json::from_str(trimmed)?)
}

// ── 工具函数 ───────────────────────────────────────────────

/// 打印结构化输出对比结果
///
/// 尝试解析原始文本为 JSON，打印解析结果、字段完整性和输出预览。
/// 用于直观对比 Schema 路径和 Example 路径的输出质量。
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
    println!("  [{label}] 包含 markdown 包裹: {}", if has_markdown { "是" } else { "否" });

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
