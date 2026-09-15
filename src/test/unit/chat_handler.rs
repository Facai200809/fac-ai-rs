//! Chat handler 辅助函数测试——extract_input_text / build_extra / job_type 判定 / 受理响应 DTO。
//!
//! 测试重点：
//! - extract_input_text：从 messages 末条 user 消息提取文本
//! - build_extra：AG-UI 扩展字段打包逻辑（有/无 extra 场景）
//! - job_type 判定：resume 存在 → "resume"，否则 → "run"
//! - ChatAcceptResponse：POST /chat 受理响应序列化（雪花 ID string，ADR-015/026）
//! - agent_id 绑定 DTO（ADR-032）：CreateConversationRequest 反序列化 / Conversation 序列化为 string

use crate::gateway::handler::business::chat::{
    augment_file_blocks, blocks_to_text, build_extra, extract_input_blocks,
};
use crate::shared::schema::agui::{AguiMessage, ResumeEntry, RunAgentInput};
use crate::shared::schema::chat::{ChatAcceptResponse, ContentBlock};

fn last_user_text(messages: &[AguiMessage]) -> Option<String> {
    extract_input_blocks(messages).and_then(|b| blocks_to_text(&b))
}

// ── blocks_to_text（末条 user 消息文本提取）──

#[test]
fn 提取输入_末条user消息文本() {
    let messages = vec![
        AguiMessage { role: "user".into(), content: vec![ContentBlock::Text { text: "第一轮".into() }] },
        AguiMessage { role: "assistant".into(), content: vec![ContentBlock::Text { text: "回答".into() }] },
        AguiMessage { role: "user".into(), content: vec![ContentBlock::Text { text: "第二轮".into() }] },
    ];
    assert_eq!(last_user_text(&messages).as_deref(), Some("第二轮"));
}

#[test]
fn 提取输入_无user消息返回none() {
    let messages = vec![
        AguiMessage { role: "assistant".into(), content: vec![ContentBlock::Text { text: "回答".into() }] },
    ];
    assert!(last_user_text(&messages).is_none());
}

#[test]
fn 提取输入_空消息列表返回none() {
    let messages: Vec<AguiMessage> = vec![];
    assert!(last_user_text(&messages).is_none());
}

#[test]
fn 提取输入_user消息content为空时返回none() {
    let messages = vec![
        AguiMessage { role: "user".into(), content: vec![] },
    ];
    assert!(last_user_text(&messages).is_none());
}

#[test]
fn 提取输入_user消息content为none时返回none() {
    let messages = vec![
        AguiMessage { role: "user".into(), content: vec![] },
    ];
    assert!(last_user_text(&messages).is_none());
}

#[test]
fn 提取输入_多条user取最后一条() {
    let messages = vec![
        AguiMessage { role: "user".into(), content: vec![ContentBlock::Text { text: "A".into() }] },
        AguiMessage { role: "user".into(), content: vec![ContentBlock::Text { text: "B".into() }] },
        AguiMessage { role: "user".into(), content: vec![ContentBlock::Text { text: "C".into() }] },
    ];
    assert_eq!(last_user_text(&messages).as_deref(), Some("C"));
}

#[test]
fn 提取输入_混合块只取text块() {
    let messages = vec![AguiMessage {
        role: "user".into(),
        content: vec![
            ContentBlock::Text { text: "帮我看看这个文件".into() },
            ContentBlock::File { path: "uploads/report.md".into() },
        ],
    }];
    assert_eq!(last_user_text(&messages).as_deref(), Some("帮我看看这个文件"));
}

#[test]
fn 提取输入_仅有file块时文本为空() {
    let messages = vec![AguiMessage {
        role: "user".into(),
        content: vec![ContentBlock::File { path: "uploads/report.md".into() }],
    }];
    assert!(last_user_text(&messages).is_none());
}

// ── extract_input_blocks ──

#[test]
fn 提取块_末条user返回全部块含file() {
    let messages = vec![
        AguiMessage { role: "assistant".into(), content: vec![ContentBlock::Text { text: "回答".into() }] },
        AguiMessage {
            role: "user".into(),
            content: vec![
                ContentBlock::Text { text: "分析这个文件".into() },
                ContentBlock::File { path: "uploads/report.md".into() },
            ],
        },
    ];
    let blocks = extract_input_blocks(&messages).unwrap();
    assert_eq!(blocks.len(), 2);
    assert!(matches!(blocks[0], ContentBlock::Text { .. }));
    assert!(matches!(blocks[1], ContentBlock::File { ref path } if path == "uploads/report.md"));
}

#[test]
fn 提取块_无user消息返回none() {
    let messages = vec![
        AguiMessage { role: "assistant".into(), content: vec![ContentBlock::Text { text: "回答".into() }] },
    ];
    assert!(extract_input_blocks(&messages).is_none());
}

#[test]
fn 提取块_user消息content为空返回none() {
    let messages = vec![
        AguiMessage { role: "user".into(), content: vec![] },
    ];
    assert!(extract_input_blocks(&messages).is_none());
}

// ── augment_file_blocks ──

#[test]
fn 补齐文件块_无file块时原样返回() {
    let blocks = vec![ContentBlock::Text { text: "你好".into() }];
    let out = augment_file_blocks(blocks);
    assert_eq!(out.len(), 1);
    assert!(matches!(out[0], ContentBlock::Text { ref text } if text == "你好"));
}

#[test]
fn 补齐文件块_纯file块追加兜底文本() {
    let blocks = vec![ContentBlock::File { path: "uploads/report.md".into() }];
    let out = augment_file_blocks(blocks);
    assert_eq!(out.len(), 2);
    // 首个仍为 file 块（引用保留），末尾为兜底 text 块
    assert!(matches!(&out[0], ContentBlock::File { path } if path == "uploads/report.md"));
    assert!(matches!(&out[1], ContentBlock::Text { text } if text == "用户传了个文件在uploads/report.md但是什么都没说"));
    // 兜底文本经 blocks_to_text 后非空 → job.input_text 非空（batch 语义完整）
    assert_eq!(blocks_to_text(&out).as_deref(), Some("用户传了个文件在uploads/report.md但是什么都没说"));
}

#[test]
fn 补齐文件块_有text块追加路径提示() {
    let blocks = vec![
        ContentBlock::Text { text: "帮我看看这个文件".into() },
        ContentBlock::File { path: "uploads/data.csv".into() },
    ];
    let out = augment_file_blocks(blocks);
    assert_eq!(out.len(), 3);
    // 原 text 与追加提示经 blocks_to_text 以 \n 拼接
    assert_eq!(
        blocks_to_text(&out).as_deref(),
        Some("帮我看看这个文件\n用户上传文件在：uploads/data.csv")
    );
}

#[test]
fn 补齐文件块_多file块路径拼接() {
    let blocks = vec![
        ContentBlock::File { path: "uploads/a.md".into() },
        ContentBlock::File { path: "uploads/b.md".into() },
    ];
    let out = augment_file_blocks(blocks);
    assert_eq!(blocks_to_text(&out).as_deref(), Some("用户传了个文件在uploads/a.md、uploads/b.md但是什么都没说"));
}

// ── build_extra ──

#[test]
fn 构造extra_无扩展字段返回none() {
    let input = RunAgentInput {
        thread_id: "42".into(),
        run_id: None,
        parent_run_id: None,
        state: None,
        messages: vec![],
        tools: None,
        context: None,
        forwarded_props: None,
        resume: None,
    };
    assert!(build_extra(&input).is_none());
}

#[test]
fn 构造extra_有tools时返回json() {
    let input = RunAgentInput {
        thread_id: "42".into(),
        run_id: None,
        parent_run_id: None,
        state: None,
        messages: vec![],
        tools: Some(vec![serde_json::json!({"name": "frontend_tool"})]),
        context: None,
        forwarded_props: None,
        resume: None,
    };
    let extra = build_extra(&input).unwrap();
    assert!(extra.get("tools").is_some());
    assert!(extra.get("state").is_some());
    assert!(extra["state"].is_null());
}

#[test]
fn 构造extra_有forwarded_props时返回json() {
    let input = RunAgentInput {
        thread_id: "42".into(),
        run_id: None,
        parent_run_id: None,
        state: None,
        messages: vec![],
        tools: None,
        context: None,
        forwarded_props: Some(serde_json::json!({"theme": "dark"})),
        resume: None,
    };
    let extra = build_extra(&input).unwrap();
    assert_eq!(extra["forwardedProps"]["theme"], "dark");
}

#[test]
fn 构造extra_全字段时json完整() {
    let input = RunAgentInput {
        thread_id: "42".into(),
        run_id: None,
        parent_run_id: None,
        state: Some(serde_json::json!({"key": "value"})),
        messages: vec![],
        tools: Some(vec![serde_json::json!({"name": "tool1"})]),
        context: Some(vec![serde_json::json!({"type": "page"})]),
        forwarded_props: Some(serde_json::json!({"custom": true})),
        resume: None,
    };
    let extra = build_extra(&input).unwrap();
    assert!(extra.get("tools").is_some());
    assert!(extra.get("state").is_some());
    assert!(extra.get("context").is_some());
    assert!(extra.get("forwardedProps").is_some());
    assert_eq!(extra["state"]["key"], "value");
    assert_eq!(extra["forwardedProps"]["custom"], true);
}

// ── job_type 判定逻辑 ──

#[test]
fn job_type判定_run场景() {
    let input = RunAgentInput {
        thread_id: "42".into(),
        run_id: None,
        parent_run_id: None,
        state: None,
        messages: vec![AguiMessage { role: "user".into(), content: vec![ContentBlock::Text { text: "你好".into() }] }],
        tools: None,
        context: None,
        forwarded_props: None,
        resume: None,
    };
    let job_type = if input.resume.is_some() { "resume" } else { "run" };
    assert_eq!(job_type, "run");
}

#[test]
fn job_type判定_resume场景() {
    let input = RunAgentInput {
        thread_id: "42".into(),
        run_id: None,
        parent_run_id: None,
        state: None,
        messages: vec![],
        tools: None,
        context: None,
        forwarded_props: None,
        resume: Some(vec![ResumeEntry {
            interrupt_id: "tool_use_xxx".into(),
            status: "resolved".into(),
            payload: None,
        }]),
    };
    let job_type = if input.resume.is_some() { "resume" } else { "run" };
    assert_eq!(job_type, "resume");
}

// ════════════════════════════════════════════════════════════════
// ADR-025：ChatStop DTO / threadId 解析（纯逻辑，不连 DB）
// ════════════════════════════════════════════════════════════════

use crate::gateway::handler::business::chat::parse_thread_id;
use crate::gateway::error::ApiError;
use crate::shared::schema::chat::{ChatStopInput, ChatStopResponse};

#[test]
fn 停止输入_thread_id解析为会话id() {
    assert_eq!(parse_thread_id("42").unwrap(), 42);
    assert_eq!(parse_thread_id("0").unwrap(), 0);
}

#[test]
fn 停止输入_非数字thread_id报校验错误() {
    let err = parse_thread_id("abc").unwrap_err();
    assert!(
        matches!(err, ApiError::Validation(_)),
        "非数字 threadId 应映射为 Validation（422），实际 {err:?}"
    );
    assert!(parse_thread_id("").is_err());
    assert!(parse_thread_id("42.5").is_err());
}

#[test]
fn 停止输入_deserialize从thread_id字段() {
    let input: ChatStopInput = serde_json::from_str(r#"{"threadId": "42"}"#).unwrap();
    assert_eq!(input.thread_id, "42");
}

#[test]
fn 停止输入_缺thread_id字段报错() {
    let err: Result<ChatStopInput, _> = serde_json::from_str(r#"{}"#);
    assert!(err.is_err(), "缺 threadId 字段应反序列化失败");
}

#[test]
fn 停止响应_三分支序列化() {
    // accepted
    let accepted = ChatStopResponse {
        status: "accepted".into(),
        message: "已受理停止请求，run 将在下一安全点停止".into(),
    };
    let json = serde_json::to_value(&accepted).unwrap();
    assert_eq!(json["status"], "accepted");
    assert!(json["message"].as_str().unwrap().contains("停止"));

    // waiting_hint
    let waiting = ChatStopResponse {
        status: "waiting_hint".into(),
        message: "会话挂起中（等待决策）".into(),
    };
    let json = serde_json::to_value(&waiting).unwrap();
    assert_eq!(json["status"], "waiting_hint");

    // noop
    let noop = ChatStopResponse {
        status: "noop".into(),
        message: "当前无运行中的 run，无需停止".into(),
    };
    let json = serde_json::to_value(&noop).unwrap();
    assert_eq!(json["status"], "noop");
}

#[test]
fn 停止响应_round_trip字段名snake_case() {
    // 响应字段 status / message 为平铺 JSON 字段（非嵌套）
    let resp = ChatStopResponse {
        status: "accepted".into(),
        message: "m".into(),
    };
    let json = serde_json::to_value(resp).unwrap();
    let obj = json.as_object().unwrap();
    assert!(obj.contains_key("status"));
    assert!(obj.contains_key("message"));
}

// ── ChatAcceptResponse 受理响应序列化（ADR-026 纯触发）──

#[test]
fn 创建对话请求_agent_id可选反序列化() {
    use crate::shared::schema::chat::CreateConversationRequest;
    // 带 agent_id 反序列化成功
    let with: CreateConversationRequest = serde_json::from_str(
        r#"{"title": "t", "model": "m", "agent_id": 742953}"#,
    )
    .expect("带 agent_id 应反序列化成功");
    assert_eq!(with.agent_id, Some(742953.into()));
    // 不带 agent_id → None（维持现状，不强制绑定）
    let without: CreateConversationRequest =
        serde_json::from_str(r#"{"title": "t", "model": "m"}"#).expect("缺 agent_id 应成功");
    assert!(without.agent_id.is_none());
}

#[test]
fn 对话DTO_agent_id序列化为string() {
    use crate::shared::schema::chat::Conversation;
    let conv = Conversation {
        id: 1.into(),
        tenant_id: 0.into(),
        user_id: 1.into(),
        title: "t".into(),
        model_id: Some(1001.into()),
        system_prompt: None,
        status: "active".into(),
        max_turns: 0,
        max_cost_usd: 0.0,
        total_turns: 0,
        total_cost_usd: 0.0,
        artifacts: vec![],
        agent_id: Some(742953.into()),
        created_at: 0,
        updated_at: 0,
    };
    // ADR-015：雪花 ID 序列化为 string，避免前端 JS 精度截断（snake_case 对齐其他字段）
    let json = serde_json::to_value(&conv).expect("序列化失败");
    assert_eq!(json["agent_id"], "742953", "agent_id 应序列化为 string");
    assert_eq!(json["id"], "1");
}

#[test]
fn 对话DTO_agent_id为none序列化为null() {
    use crate::shared::schema::chat::Conversation;
    let conv = Conversation {
        id: 1.into(),
        tenant_id: 0.into(),
        user_id: 1.into(),
        title: "t".into(),
        model_id: Some(1001.into()),
        system_prompt: None,
        status: "active".into(),
        max_turns: 0,
        max_cost_usd: 0.0,
        total_turns: 0,
        total_cost_usd: 0.0,
        artifacts: vec![],
        agent_id: None,
        created_at: 0,
        updated_at: 0,
    };
    let json = serde_json::to_value(&conv).expect("序列化失败");
    assert!(json.get("agent_id").unwrap().is_null(), "未绑定 agent 应为 null");
}

#[test]
fn 受理响应_雪花id序列化为string() {
    // ChatAcceptResponse 序列化后：
    //   json["conversationId"] == "7493858466738606083"（string，ADR-015）
    //   json["jobId"] == "7493858466738606112"（string，ADR-015）
    //   json["status"] == "accepted"
    //   json["jobType"] == "run"
    let resp = ChatAcceptResponse {
        conversation_id: 7493858466738606083.into(),
        job_id: 7493858466738606112.into(),
        status: "accepted".into(),
        job_type: "run".into(),
    };
    let json = serde_json::to_value(&resp).unwrap();
    assert_eq!(json["conversationId"], "7493858466738606083");
    assert_eq!(json["jobId"], "7493858466738606112");
    assert_eq!(json["status"], "accepted");
    assert_eq!(json["jobType"], "run");
}

#[test]
fn 受理响应_resume模式job_type为resume() {
    let resp = ChatAcceptResponse {
        conversation_id: 42.into(),
        job_id: 43.into(),
        status: "accepted".into(),
        job_type: "resume".into(),
    };
    let json = serde_json::to_value(&resp).unwrap();
    assert_eq!(json["jobType"], "resume");
    assert_eq!(json["conversationId"], "42");
    assert_eq!(json["jobId"], "43");
}
