//! `agent::context` 模块单元测试
//!
//! 覆盖组件 + token 预估：
//! - `ContextConfig`：默认值（400000 / 10 / 51200）
//! - `MemoryInjector`：冷/温记忆段落格式化、空记录 → None、温记忆条数截断
//! - `ContextBuilder`：system_prompt 组装（base → 工具 → 冷 → 温 → 任务锚点）、
//!   system 消息替换/插入
//! - `compactor`：token 预估（ASCII / CJK / 混合）、压缩触发判定
//! - `OutputTruncator`：未超限原样返回、超限截断 + 落盘 + 占位符、多字节边界、
//!   落盘失败降级

#![allow(non_snake_case)]

use std::path::PathBuf;

use serde_json::json;

use crate::agent::context::builder::ContextBuilder;
use crate::agent::context::compactor;
use crate::agent::context::memory_injector::{MemoryInjection, MemoryInjector};
use crate::agent::context::truncator::OutputTruncator;
use crate::agent::context::ContextConfig;
use crate::agent::hook::InferenceRequest;
use crate::agent::session::{Session, SessionConfig};
use crate::agent::tool::ToolSpec;
use crate::shared::schema::chat::{ContentBlock, ConversationHistory, Message, MessageRole};
use crate::shared::schema::memory::{MemoryRecord, MemoryZone};

// ── fixture ──────────────────────────────────────────────

/// 构造测试用 SessionConfig（纯内存会话）
fn test_config() -> SessionConfig {
    SessionConfig {
        system_prompt: "你是测试助手".into(),
        workspace_root: PathBuf::from("/tmp/ws-test"),
        max_turns: 5,
        max_cost_cny: 1.0,
        tool_timeout_secs: 10,
        compaction_threshold: 400_000,
    }
}

fn make_session() -> Session {
    Session::new_in_memory(test_config(), 1, 1)
}

/// 构造记忆记录（cold 全字段）
fn make_record(key: &str, value: &str) -> MemoryRecord {
    MemoryRecord {
        id: 1.into(),
        tenant_id: 1.into(),
        zone: MemoryZone::Cold,
        entity_id: 1.into(),
        entity_type: "user".into(),
        key: key.into(),
        value: value.into(),
        source_conversation_id: None,
        confidence: Some(0.9),
        expires_at: None,
        conversation_id: None,
        created_at: 0,
        updated_at: 0,
    }
}

/// 构造带描述与参数的 ToolSpec 清单
fn make_tool_specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "echo".into(),
        description: "回显输入参数".into(),
        schema: json!({
            "type": "object",
            "properties": {
                "input": {"type": "string", "description": "输入文本"}
            },
            "required": ["input"]
        }),
    }]
}

/// 构造默认推理请求视图（首条 system + 一条 user）
fn make_req() -> InferenceRequest {
    let mut history = ConversationHistory::default();
    history.append(Message::system("旧系统提示"));
    history.append(Message::user("原始用户消息"));
    InferenceRequest {
        history,
        tools: make_tool_specs(),
    }
}

/// 提取消息的纯文本内容（拼接所有 Text block）
fn extract_text(msg: &Message) -> String {
    msg.content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// 构造截断测试用的临时 workspace（每调用唯一，避免并行测试互相删除）
fn temp_workspace() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "mas-ctx-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("创建测试临时目录");
    dir
}

// ════════════════════════════════════════════════════════════════
// ContextConfig 默认值
// ════════════════════════════════════════════════════════════════

#[test]
fn context_config默认值合理() {
    let cfg = ContextConfig::default();
    assert_eq!(cfg.compaction_threshold, 400_000);
    assert_eq!(cfg.max_warm_records, 10);
    assert_eq!(cfg.tool_output_max_bytes, 51200);
    assert!(!cfg.base_prompt.is_empty(), "base_prompt 不应为空");
}

// ════════════════════════════════════════════════════════════════
// MemoryInjector::format
// ════════════════════════════════════════════════════════════════

#[test]
fn memory_injector_冷温记录格式化为段落() {
    let injector = MemoryInjector::new(10);
    let cold = vec![make_record("偏好", "简洁回复")];
    let warm = vec![make_record("近期", "正在测试记忆注入")];
    let inj = injector.format(&cold, &warm);

    let cold_section = inj.cold_section.expect("有冷记忆应有段落");
    assert!(cold_section.contains("## 长期记忆（用户画像）"));
    assert!(cold_section.contains("- 偏好: 简洁回复"));

    let warm_section = inj.warm_section.expect("有温记忆应有段落");
    assert!(warm_section.contains("## 近期记忆"));
    assert!(warm_section.contains("- 近期: 正在测试记忆注入"));
}

#[test]
fn memory_injector_空记录返回None() {
    let injector = MemoryInjector::new(10);
    // 全空
    let inj = injector.format(&[], &[]);
    assert!(inj.cold_section.is_none());
    assert!(inj.warm_section.is_none());

    // 只有冷记忆
    let inj = injector.format(&[make_record("k", "v")], &[]);
    assert!(inj.cold_section.is_some());
    assert!(inj.warm_section.is_none());
}

#[test]
fn memory_injector_温记忆超限截断条数() {
    let injector = MemoryInjector::new(2);
    let warm: Vec<_> = (0..5).map(|i| make_record(&format!("k{i}"), "v")).collect();
    let inj = injector.format(&[], &warm);

    let section = inj.warm_section.expect("有温记忆应有段落");
    assert!(section.contains("- k0: v"));
    assert!(section.contains("- k1: v"));
    assert!(!section.contains("k2"), "超出 max_warm_records 的记录应被丢弃");
}

// ════════════════════════════════════════════════════════════════
// ContextBuilder::apply + build_system_prompt
// ════════════════════════════════════════════════════════════════

#[test]
fn context_builder_apply_组装system含全部段落且顺序固定() {
    let builder = ContextBuilder::new("你是测试助手".into(), String::new());
    let mut session = make_session();
    // 追加带 turn 的 user 消息作为任务锚点来源
    session.history.append(Message::user("请帮我完成报表").with_turn(1));

    let injection = MemoryInjection {
        cold_section: Some("## 长期记忆（用户画像）\n\n- 偏好: 简洁".into()),
        warm_section: Some("## 近期记忆\n\n- 近期: 分析中".into()),
    };
    let mut req = make_req();
    builder.apply(&session, &mut req, &injection, "");

    // 首条 system 被替换
    let sys = &req.history.messages[0];
    assert!(matches!(sys.role, MessageRole::System));
    let text = extract_text(sys);

    // 段落顺序固定：base → 工具 → 冷记忆 → 温记忆 → 任务锚点
    let base_idx = text.find("你是测试助手").expect("含 base");
    let tool_idx = text.find("## 可用工具").expect("含工具清单");
    let cold_idx = text.find("## 长期记忆").expect("含冷记忆");
    let warm_idx = text.find("## 近期记忆").expect("含温记忆");
    let anchor_idx = text.find("## 当前任务").expect("含任务锚点");
    assert!(
        base_idx < tool_idx && tool_idx < cold_idx && cold_idx < warm_idx && warm_idx < anchor_idx,
        "段落顺序应为 base → 工具 → 冷 → 温 → 锚点"
    );

    // 工具清单细节：名称 / 描述 / 参数必填标记
    assert!(text.contains("### echo"));
    assert!(text.contains("回显输入参数"));
    assert!(text.contains("input (必填): 输入文本"));

    // 任务锚点格式
    assert!(text.contains("用户要求你完成: \"请帮我完成报表\""));
    assert!(text.contains("始终以此为目标。"));
}

#[test]
fn context_builder_apply_无记忆时不含记忆段() {
    let builder = ContextBuilder::new("你是测试助手".into(), String::new());
    let session = make_session(); // 无 user 消息
    let mut req = make_req();
    builder.apply(&session, &mut req, &MemoryInjection::default(), "");

    let text = extract_text(&req.history.messages[0]);
    assert!(!text.contains("## 长期记忆"));
    assert!(!text.contains("## 近期记忆"));
    assert!(text.contains("## 可用工具"));
    // 无 user 消息 → 无任务锚点段
    assert!(!text.contains("## 当前任务"));
}

#[test]
fn context_builder_apply_首条非system时插入() {
    let builder = ContextBuilder::new("你是测试助手".into(), String::new());
    let session = make_session();
    let mut req = InferenceRequest {
        history: ConversationHistory::default(), // 空历史
        tools: make_tool_specs(),
    };
    builder.apply(&session, &mut req, &MemoryInjection::default(), "");

    assert_eq!(req.history.messages.len(), 1);
    assert!(matches!(req.history.messages[0].role, MessageRole::System));
}

// ════════════════════════════════════════════════════════════════
// OutputTruncator::truncate
// ════════════════════════════════════════════════════════════════

#[test]
fn output_truncator_未超限原样返回且不落盘() {
    let truncator = OutputTruncator::new(100);
    let workspace = temp_workspace();
    let out = truncator.truncate("echo", "short output", &workspace);

    assert!(!out.was_truncated);
    assert_eq!(out.text, "short output");
    assert!(out.full_output_path.is_none());
    assert!(out.relative_path.is_none());
    // 未超限不创建缓存目录
    assert!(!workspace.join(".agents/tool-result-cache").exists());
    let _ = std::fs::remove_dir_all(&workspace);
}

#[test]
fn output_truncator_超限截断落盘且含占位符() {
    let truncator = OutputTruncator::new(16); // half = 8
    let workspace = temp_workspace();
    let long = "a".repeat(10_000);
    let out = truncator.truncate("echo", &long, &workspace);

    assert!(out.was_truncated);

    // 落盘文件：完整内容 + 相对路径以 .agents/tool-result-cache/ 开头（ADR-055）
    let full_path = out.full_output_path.clone().expect("应有落盘路径");
    assert_eq!(std::fs::read_to_string(&full_path).unwrap(), long, "落盘内容应为完整输出");
    let rel = out.relative_path.clone().expect("应有相对路径");
    assert!(rel.starts_with(".agents/tool-result-cache"));
    assert_eq!(rel.extension().and_then(|e| e.to_str()), Some("txt"), "落盘文件应为 .txt 后缀");

    // 截断文本：头尾各 half + 占位符 + 相对路径
    assert!(out.text.starts_with(&"a".repeat(8)), "应保留前半部分");
    assert!(out.text.ends_with(&"a".repeat(8)), "应保留后半部分");
    assert!(out.text.contains("[前半部分...]"));
    assert!(out.text.contains("[后半部分...]"));
    assert!(out.text.contains(&rel.display().to_string()));
    assert!(out.text.contains("字节已截断"));
    assert!(out.text.len() < long.len(), "截断后应短于原文");

    let _ = std::fs::remove_dir_all(&workspace);
}

#[test]
fn output_truncator_max_bytes为零不截断() {
    let truncator = OutputTruncator::new(0);
    let workspace = temp_workspace();
    let long = "x".repeat(1000);
    let out = truncator.truncate("echo", &long, &workspace);

    assert!(!out.was_truncated);
    assert_eq!(out.text.len(), 1000);
    let _ = std::fs::remove_dir_all(&workspace);
}

#[test]
fn output_truncator_多字节文本截断不panic且边界安全() {
    // 中文每字符 3 字节：half=6 恰落在字符中间，验证 boundary_before 对齐
    let truncator = OutputTruncator::new(12);
    let workspace = temp_workspace();
    let long = "中文内容重复测试".repeat(20);
    let out = truncator.truncate("echo", &long, &workspace);

    assert!(out.was_truncated);
    assert!(out.text.is_char_boundary(out.text.len()), "截断文本应保持合法 UTF-8");
    let _ = std::fs::remove_dir_all(&workspace);
}

#[test]
fn output_truncator_落盘失败降级为纯占位符() {
    let truncator = OutputTruncator::new(16);
    let dir = temp_workspace();
    // workspace 指向一个已存在的普通文件 → create_dir_all 必然失败
    let blocker = dir.join("blocker.txt");
    std::fs::write(&blocker, "x").unwrap();

    let out = truncator.truncate("echo", &"b".repeat(64), &blocker);
    assert!(out.was_truncated);
    assert!(out.full_output_path.is_none());
    assert!(out.relative_path.is_none());
    assert!(out.text.contains("完整输出过长已丢弃"), "降级占位符应明确提示丢弃");
    let _ = std::fs::remove_dir_all(&dir);
}

// ════════════════════════════════════════════════════════════════
// compactor：token 预估 + 压缩触发判定
// ════════════════════════════════════════════════════════════════

#[test]
fn estimate_tokens_纯ascii() {
    // "hello world" = 11 ASCII chars → ceil(11/4) = 3
    assert_eq!(compactor::estimate_tokens("hello world"), 3);
}

#[test]
fn estimate_tokens_纯中文() {
    // "你好世界" = 4 CJK chars → ceil(4*7/10) = ceil(2.8) = 3
    assert_eq!(compactor::estimate_tokens("你好世界"), 3);
}

#[test]
fn estimate_tokens_混合() {
    // "hello 你好" = 6 ASCII + 2 CJK
    // ASCII: ceil(6/4) = 2; CJK: ceil(2*7/10) = ceil(1.4) = 2 → total 4
    assert_eq!(compactor::estimate_tokens("hello 你好"), 4);
}

#[test]
fn estimate_tokens_空字符串() {
    assert_eq!(compactor::estimate_tokens(""), 0);
}

#[test]
fn estimate_history_tokens_含消息开销() {
    let history = ConversationHistory {
        messages: vec![Message::user("hi")], // "hi" = 2 ASCII → 1 token + 4 overhead
    };
    assert_eq!(compactor::estimate_history_tokens(&history), 5);
}

#[test]
fn needs_compaction_低于阈值不触发() {
    let history = ConversationHistory {
        messages: vec![Message::user("short")],
    };
    assert!(!compactor::needs_compaction(&history, 400_000));
}

#[test]
fn needs_compaction_超阈值触发() {
    // 构造一条超长消息
    let long_text = "a".repeat(2_000_000); // ~500K tokens
    let history = ConversationHistory {
        messages: vec![Message::user(long_text)],
    };
    assert!(compactor::needs_compaction(&history, 400_000));
}

#[test]
fn compactor_extract_last_user_正常提取() {
    let history = ConversationHistory {
        messages: vec![
            Message::system("sys"),
            Message::user("第一条"),
            Message::assistant_text("回答"),
            Message::user("第二条"),
        ],
    };
    let last = compactor::extract_last_user_message(&history).unwrap();
    match &last.content[0] {
        ContentBlock::Text { text } => assert_eq!(text, "第二条"),
        _ => panic!("期望 Text block"),
    }
}

#[test]
fn compactor_serialize_跳过首条system() {
    let history = ConversationHistory {
        messages: vec![
            Message::system("系统提示"),
            Message::user("你好"),
            Message::assistant_text("你好！"),
        ],
    };
    let serialized = compactor::serialize_history_for_summary(&history);
    assert!(!serialized.contains("系统提示"), "应跳过首条 system");
    assert!(serialized.contains("[user] 你好"));
    assert!(serialized.contains("[assistant] 你好！"));
}

#[test]
fn compactor_truncate_text_多字节安全截断() {
    // 中文每字符 3 字节，截断点 7 在字符中间，应回退到 char boundary
    let long = "你好世界测试".repeat(10); // 60 chars = 180 bytes
    let result = compactor::truncate_text(&long, 7, "[", "]");
    assert!(result.starts_with("["));
    assert!(result.ends_with("...]"));
    // 截断点 7 回退到 6（两个中文字 = 6 bytes）
    assert!(result.contains("你好"));
}
