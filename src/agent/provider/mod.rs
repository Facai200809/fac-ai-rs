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

use crate::shared::config::loader::LlmConfig;

/// 从 [`LlmConfig`] 构造 Provider（工厂函数）
///
/// 返回 `Box<dyn LlmProvider>`，LoopEngine 持有 trait 对象，不绑定具体实现。
pub fn build_provider(cfg: &LlmConfig) -> anyhow::Result<Box<dyn LlmProvider>> {
    Ok(Box::new(core::GenaiProvider::from_config(cfg)?))
}

/// 构造 Provider，可选择用 `model_override` 覆盖配置里的默认 model（ADR-032）。
///
/// - `Some(model)` 且非空 → 以该 model 构建；`None` 或空串 → 用 `cfg.model`。
/// - 不修改调用方传入的 `cfg`（内部 clone + 局部替换保证并发隔离）。
pub fn build_provider_with_model(
    cfg: &LlmConfig,
    model_override: Option<&str>,
) -> anyhow::Result<Box<dyn LlmProvider>> {
    let mut cfg = cfg.clone();
    if let Some(m) = model_override.filter(|s| !s.is_empty()) {
        cfg.model = m.to_owned();
    }
    build_provider(&cfg)
}

/// Demo 调度入口——验证 genai 连通性
///
/// `demo` 参数选择验证场景：`chat`（默认）/ `tool` / `structured`。
/// 内部调用 demo 函数，不经过 `LlmProvider` trait（demo 直接使用 genai API）。
pub async fn run_demo(cfg: &LlmConfig, demo: &str) -> anyhow::Result<()> {
    let client = core::build_client(cfg)?;
    let model = &cfg.model;
    match demo {
        "tool" => demo::run_tool_demo(&client, model).await,
        "structured" => demo::run_structured_demo(&client, model).await,
        _ => demo::run_chat_demo(&client, model).await,
    }
}
