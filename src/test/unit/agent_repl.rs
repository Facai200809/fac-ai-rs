//! AgentSession（agent/repl 模块）单元测试
//!
//! 聚焦会话语义（用 mock provider，不连真实 LLM / DB）：
//! - 纯内存会话装配与模式属性
//! - 多轮对话：history 累积、预算消耗递增
//! - 挂起流程：ask_user → Suspended outcome、挂起清单、Waiting 状态
//! - 挂起后可继续对话（纯内存模式语义）
//! - 工具注册表清单（诊断展示）

use std::collections::VecDeque;

use serde_json::json;

use crate::agent::provider::{
    LlmProvider, ProviderResponse, StopReason,
};
use crate::agent::repl::{AgentMode, AgentSession};
use crate::agent::session::RunStatus;
use crate::agent::tool::ToolSpec;
use crate::shared::config::loader::{
    AgentConfig, AppConfig, DatabaseConfig, GatewayConfig, RedisConfig, SystemConfig,
    WorkerConfig,
};
use crate::shared::schema::chat::{ConversationHistory, ToolCall};

// ── fixture ──────────────────────────────────────────────

/// 构造测试用 AppConfig（workspace 指向临时目录，避免污染项目目录）
fn test_config() -> AppConfig {
    let ws = std::env::temp_dir()
        .join(format!("fac-repl-test-{}", uuid::Uuid::new_v4()))
        .to_string_lossy()
        .into_owned();
    AppConfig {
        kb: None,
        system: SystemConfig {
            log_level: "info".into(),
            snowflake_machine_id: 1,
            snowflake_node_id: 1,
            mode: "dev".into(),
        },
        gateway: GatewayConfig {
            host: "0.0.0.0".into(),
            port: 8080,
            jwt_secret: Some("test-secret".into()),
            jwt_exp_hours: 24,
        },
        agent: AgentConfig {
            mcp_enable: false,
            skill_enable: false,
            skill_max_catalog: 50,
            skills_dir: "skills".into(),
            skill_import_staging: ".skill-import-staging".into(),
            mcp_max_servers: 10,
            mcp_secret_key: None,
            a2a_enable: false,
            workspace: ws,
            deno_path: "deno".into(),
            python_path: "python".into(),
            max_turns: 10,
            max_cost_cny: 5.0,
            tool_timeout_secs: 30,
            compaction_threshold: 400_000,
            max_warm_records: 10,
            tool_output_max_bytes: 51200,
            searxng_url: None,
            mcp_assemble_concurrency: 4,
            mcp_connect_max_retries: 2,
            mcp_connect_retry_backoff_ms: 200,
        },
        worker: WorkerConfig {
            max_concurrency: 10,
            poll_interval: 2,
        },
        database: DatabaseConfig {
            driver: "postgres".into(),
            host: "localhost".into(),
            port: 5432,
            username: "postgres".into(),
            password: "postgres".into(),
            db: "facai".into(),
            max_connections: 10,
        },
        redis: RedisConfig {
            host: "localhost".into(),
            port: 6379,
            password: String::new(),
            db: 0,
        },
        doc_mcp: None,
        llm: None,
        policy: None,
        open: None,
    }
}

/// EndTurn 文本响应
fn end_turn_response(text: &str) -> ProviderResponse {
    ProviderResponse {
        stop_reason: StopReason::EndTurn,
        text: Some(text.into()),
        tool_calls: vec![],
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    }
}

/// ask_user 工具调用响应（触发挂起）
fn ask_user_response() -> ProviderResponse {
    ProviderResponse {
        stop_reason: StopReason::ToolUse,
        text: None,
        tool_calls: vec![ToolCall {
            id: "call_ask_1".into(),
            name: "ask_user".into(),
            args: json!({ "question": "请确认目标" }),
        }],
        reasoning: None,
            model: String::new(),
        prompt_tokens: None,
        completion_tokens: None,
    }
}

/// 可配置响应的 MockProvider——按队列依次返回，耗尽后用默认 EndTurn
struct MockProvider {
    responses: tokio::sync::Mutex<VecDeque<ProviderResponse>>,
}

impl MockProvider {
    fn new(responses: Vec<ProviderResponse>) -> Self {
        Self {
            responses: tokio::sync::Mutex::new(responses.into()),
        }
    }
}

#[async_trait::async_trait]
impl LlmProvider for MockProvider {
    async fn chat(
        &self,
        _history: &ConversationHistory,
        _tools: &[ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        let resp = self
            .responses
            .lock()
            .await
            .pop_front()
            .unwrap_or_else(|| end_turn_response("默认回答"));
        Ok(resp)
    }
}

/// 构造纯内存 AgentSession（mock provider）
async fn make_session(cfg: &AppConfig, responses: Vec<ProviderResponse>) -> AgentSession {
    let provider = Box::new(MockProvider::new(responses));
    AgentSession::new_in_memory_with_provider(cfg, provider)
        .await
        .expect("纯内存会话装配不应失败")
}

// ── 会话装配与模式属性 ──────────────────────────────────

#[tokio::test]
async fn 纯内存会话_模式与身份属性正确() {
    let cfg = test_config();
    let session = make_session(&cfg, vec![]).await;

    assert_eq!(session.mode(), AgentMode::InMemory);
    assert_eq!(session.conversation_id(), None);
    assert_eq!(session.run_status(), RunStatus::Running);
    assert!(session.suspended_calls().is_empty());
    assert_eq!(session.budget().turns, 0);
    // history 初始只有 system 消息
    assert_eq!(session.history().messages.len(), 1);
}

#[tokio::test]
async fn 纯内存会话_工作区为临时目录() {
    let cfg = test_config();
    let session = make_session(&cfg, vec![]).await;

    let ws = session.workspace();
    // ensure_workspace() 内部调 canonicalize，macOS 上 /var 会解析为 /private/var，
    // 故比对前需把 temp_dir 也 canonicalize，避免符号链接导致前缀失配
    let td = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    assert!(ws.starts_with(&td), "workspace({}) 不在 temp_dir({}) 下", ws.display(), td.display());
    assert!(ws.is_dir(), "workspace 目录应已创建");
}

// ── 多轮对话 ────────────────────────────────────────────

#[tokio::test]
async fn 多轮对话_history累积且预算递增() {
    let cfg = test_config();
    let mut session = make_session(
        &cfg,
        vec![end_turn_response("第一轮回答"), end_turn_response("第二轮回答")],
    )
    .await;

    let first = session.chat("第一问").await.expect("第一轮 chat 不应失败");
    assert!(matches!(first, crate::agent::loop_engine::LoopOutcome::Completed { .. }));

    let second = session.chat("第二问").await.expect("第二轮 chat 不应失败");
    assert!(matches!(second, crate::agent::loop_engine::LoopOutcome::Completed { .. }));

    // system + 2×(user+assistant)
    assert_eq!(session.history().messages.len(), 5);
    // ADR-006：第二次输入开启新 batch，turns 为 batch 内相对值（1），累计轮次为 2
    assert_eq!(session.budget().batch, 2);
    assert_eq!(session.budget().turns, 1);
    assert_eq!(session.budget().total_turns, 2);
    // 成本口径（ADR-063 修订）：turn 成本来自 save_usage 落库返回值，
    // 纯内存会话无 store → 恒 0.0（成本累计语义由带真实 DB 的集成测试覆盖）
    assert_eq!(session.budget().cost_cny, 0.0);
}

#[tokio::test]
async fn 多轮对话_历史包含两轮用户输入() {
    let cfg = test_config();
    let mut session = make_session(
        &cfg,
        vec![end_turn_response("第一轮回答"), end_turn_response("第二轮回答")],
    )
    .await;

    session.chat("第一问").await.unwrap();
    session.chat("第二问").await.unwrap();

    let texts: Vec<String> = session
        .history()
        .messages
        .iter()
        .filter_map(|m| match m.role {
            crate::shared::schema::chat::MessageRole::User => Some(m.content.first().map(|b| format!("{b:?}")).unwrap_or_default()),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 2);
}

// ── 挂起流程 ────────────────────────────────────────────

#[tokio::test]
async fn 挂起_ask_user返回Suspended且清单正确() {
    let cfg = test_config();
    let mut session = make_session(&cfg, vec![ask_user_response()]).await;

    let outcome = session.chat("执行任务").await.expect("chat 不应失败");
    match outcome {
        crate::agent::loop_engine::LoopOutcome::Suspended {
            text,
            suspended_calls,
        } => {
            assert_eq!(text, "请确认目标", "挂起文本应为 ask_user 的提问");
            assert_eq!(suspended_calls.len(), 1);
            assert_eq!(suspended_calls[0].tool_name, "ask_user");
            assert_eq!(suspended_calls[0].tool_use_id, "call_ask_1");
            assert_eq!(suspended_calls[0].args["question"], "请确认目标");
        }
        other => panic!("应返回 Suspended，实际: {other:?}"),
    }

    // 会话进入 Waiting，挂起清单同步到 Session
    assert_eq!(session.run_status(), RunStatus::Waiting);
    assert_eq!(session.suspended_calls().len(), 1);
    assert_eq!(session.suspended_calls()[0].tool_name, "ask_user");
}

#[tokio::test]
async fn 挂起后可继续对话_纯内存模式() {
    let cfg = test_config();
    let mut session = make_session(
        &cfg,
        vec![ask_user_response(), end_turn_response("挂起后的回答")],
    )
    .await;

    let first = session.chat("任务一").await.unwrap();
    assert!(matches!(first, crate::agent::loop_engine::LoopOutcome::Suspended { .. }));
    let len_after_suspend = session.history().messages.len();

    // 纯内存模式：挂起后直接继续 chat（不要求 resume）
    let second = session.chat("任务二").await.unwrap();
    assert!(matches!(second, crate::agent::loop_engine::LoopOutcome::Completed { .. }));
    assert!(
        session.history().messages.len() > len_after_suspend,
        "继续对话后 history 应增长"
    );
}

// ── 工具注册表清单 ──────────────────────────────────────

#[tokio::test]
async fn 工具清单_包含全部内置工具() {
    let cfg = test_config();
    let session = make_session(&cfg, vec![]).await;

    let entries = session.tool_entries();
    // 注册 15 个内置工具（含 edit_file、ls_dir、delete_file、web_structure、web_fetch、web_search、run_python_script）；
    // skill_enable=false，故不注册 skills 相关工具（activate_skill / run_skill_script）
    assert_eq!(entries.len(), 15, "应注册 15 个内置工具，实际 {}", entries.len());

    let names: Vec<&str> = entries.iter().map(|(n, _, _)| n.as_str()).collect();
    for expect in ["run_script_by_deno", "run_python_script", "read_file", "write_file", "edit_file", "ls_dir", "delete_file", "http_request", "web_structure", "web_fetch", "web_search", "memory_read", "memory_write", "finish", "ask_user"] {
        assert!(names.contains(&expect), "缺少内置工具 {expect}");
    }
}

#[tokio::test]
async fn 工具清单_终止与只读标记正确() {
    let cfg = test_config();
    let session = make_session(&cfg, vec![]).await;

    let entries = session.tool_entries();
    let entry = |name: &str| {
        entries
            .iter()
            .find(|(n, _, _)| n == name)
            .expect("工具应存在")
    };

    // 终止工具：仅 finish（ask_user 已改为挂起工具，is_terminal = false）
    assert!(entry("finish").2, "finish 应为终止工具");
    assert!(!entry("ask_user").2, "ask_user 已改为挂起工具（非终止）");
    // 只读工具：read_file / ls_dir / web_fetch / web_search / memory_read
    assert!(entry("read_file").1, "read_file 应为只读工具");
    assert!(entry("ls_dir").1, "ls_dir 应为只读工具");
    assert!(entry("web_fetch").1, "web_fetch 应为只读工具");
    assert!(entry("web_search").1, "web_search 应为只读工具");
    assert!(entry("memory_read").1, "memory_read 应为只读工具");
    // 非只读：run_script_by_deno
    assert!(!entry("run_script_by_deno").1, "run_script_by_deno 不应为只读工具");
}
