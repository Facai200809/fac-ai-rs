//! LLM Provider 适配层
//!
//! 将 LLM 推理能力抽象为 [`LlmProvider`] trait，LoopEngine 面向 trait 编程，
//! 不绑定 genai 或任何特定 provider。
//!
//! 当前实现：[`core::GenaiProvider`]（基于 genai crate，支持 OpenAI / DeepSeek / Anthropic /
//! Gemini / Ollama 等）。
//!
//! 模块组织：
//! - `trait.rs`：`LlmProvider` trait + `ProviderResponse` + `StopReason`
//! - `core.rs`：genai Provider 核心实现 + 转换函数 + 成本计算
//! - `extra.rs`：可复用聊天工具（`chat_normal` / `chat_with_tool` / `chat_with_format`）
//! - `demo.rs`：连通性验证 demo（`run_chat_demo` / `run_tool_demo` / `run_structured_demo`）
//! - `stream_sink.rs`：流式事件 sink 实现（`NoopSink` / `RedisStreamSink`）

/// Provider trait 定义（LlmProvider / ProviderResponse / StopReason / StreamEventSink）
#[path = "trait.rs"]
pub mod provider_trait;
/// genai Provider 核心实现 + 转换函数 + 成本计算
pub mod core;
/// 可复用聊天工具（chat_normal / chat_with_tool / chat_with_format）
pub mod extra;
/// 连通性验证 demo
pub mod demo;
/// 流式事件 sink 实现（NoopSink / RedisStreamSink）
pub mod stream_sink;
/// JSON 增量字段提取器（ArtifactSink 专用）
pub mod json_extractor;
/// 产物流跟踪状态机（ArtifactSink 专用）
pub mod artifact_processor;
/// 产物流拦截装饰器（ArtifactSink）
pub mod artifact_sink;
/// 产物拦截规则查询（agent 层 entity-specific reader）
pub mod artifact_rule;

pub use provider_trait::{LlmProvider, ProviderResponse, StopReason, StreamEventSink};
pub use stream_sink::{NoopSink, RedisStreamSink};

pub(crate) use core::emit_event;

/// 运行时 LLM 端点结构（plan 24 步骤 2，全链路唯一端点载体）
///
/// - DB 源：`agent::llm::resolve_llm_endpoint` 依据 model_id 产出的端点
/// - 环境变量源：CLI / demo / 纯内存模式经 `endpoint_from_env` 产出
#[derive(Debug, Clone)]
pub struct ResolvedLlmEndpoint {
    /// 服务 base_url（如 https://api.openai.com/v1）
    pub base_url: String,
    /// provider 适配名（openai/deepseek/anthropic/gemini/ollama，对齐 core::provider_to_adapter）
    pub provider: String,
    /// 模型名
    pub model: String,
    /// 解密后的 API key（明文仅在本次进程内存中短暂持有，不落日志）
    pub api_key: String,
    /// 跳过 TLS 证书校验（全局开关）。DB 源取 `[llm] tls-insecure`，env 源取 `LLM_TLS_INSECURE`
    pub tls_insecure: bool,
}

/// 从已解析的运行时端点构造 Provider（DB 源与 env 源归一入口）
pub fn build_provider_from_endpoint(
    ep: &ResolvedLlmEndpoint,
) -> anyhow::Result<Box<dyn LlmProvider>> {
    Ok(Box::new(core::GenaiProvider::from_endpoint(ep)?))
}

/// 从环境变量装配端点（CLI / demo / 纯内存模式，不连 DB）
///
/// 读取 `LLM_BASE_URL` / `LLM_PROVIDER` / `LLM_API_KEY` / `LLM_MODEL`；
/// 任一为空或缺失 → 直接 `panic!`（用户明确要求「读不到直接 panic」）。
pub fn endpoint_from_env() -> ResolvedLlmEndpoint {
    let read = |name: &str| match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v,
        _ => panic!("缺少环境变量 {name}（LLM 资源已由数据库接管，CLI 需通过环境变量显式注入）"),
    };
    ResolvedLlmEndpoint {
        base_url: read("LLM_BASE_URL"),
        provider: read("LLM_PROVIDER"),
        api_key: read("LLM_API_KEY"),
        model: read("LLM_MODEL"),
        tls_insecure: std::env::var("LLM_TLS_INSECURE")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true")),
    }
}

/// Demo 调度入口——验证 genai 连通性（plan 24 步骤 6：改接运行时端点）
///
/// `demo` 参数选择验证场景：`chat`（默认）/ `tool` / `structured`。
/// 内部调用 demo 函数，不经过 `LlmProvider` trait（demo 直接使用 genai API）。
pub async fn run_demo(ep: &ResolvedLlmEndpoint, demo: &str) -> anyhow::Result<()> {
    let client = core::build_client(ep)?;
    let model = &ep.model;
    match demo {
        "tool" => demo::run_tool_demo(&client, model).await,
        "structured" => demo::run_structured_demo(&client, model).await,
        _ => demo::run_chat_demo(&client, model).await,
    }
}
