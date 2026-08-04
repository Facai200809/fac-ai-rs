//! LLM Provider 适配层
//!
//! 将 LLM 推理能力抽象为 [`LlmProvider`] trait，LoopEngine 面向 trait 编程，
//! 不绑定 genai 或任何特定 provider。
//!
//! 当前实现：[`GenaiProvider`]（基于 genai crate，支持 OpenAI / DeepSeek / Anthropic /
//! Gemini / Ollama 等）。
//!
//! 对外出口：
//! - [`LlmProvider`] / [`ProviderResponse`] / [`StopReason`]：trait 与统一返回类型
//! - [`build_provider`]：从 [`LlmConfig`] 构造 `Box<dyn LlmProvider>` 的工厂函数
//! - [`run_demo`]：genai 连通性验证 demo（CLI `agent run` 调用）

/// Provider trait 定义（LlmProvider / ProviderResponse / StopReason）
#[path = "trait.rs"]
pub mod provider_trait;
/// genai Provider 实现 + 转换函数 + demo 函数
pub mod genai;

pub use provider_trait::{LlmProvider, ProviderResponse, StopReason};

use crate::shared::config::loader::LlmConfig;

/// 从 [`LlmConfig`] 构造 Provider（工厂函数）
///
/// 返回 `Box<dyn LlmProvider>`，LoopEngine 持有 trait 对象，不绑定具体实现。
pub fn build_provider(cfg: &LlmConfig) -> anyhow::Result<Box<dyn LlmProvider>> {
    Ok(Box::new(genai::GenaiProvider::from_config(cfg)?))
}

/// Demo 调度入口——验证 genai 连通性
///
/// `demo` 参数选择验证场景：`chat`（默认）/ `tool` / `structured`。
/// 内部调用 genai demo 函数，不经过 `LlmProvider` trait（demo 直接使用 genai API）。
pub async fn run_demo(cfg: &LlmConfig, demo: &str) -> anyhow::Result<()> {
    let client = genai::build_client(cfg)?;
    let model = &cfg.model;
    match demo {
        "tool" => genai::run_tool_demo(&client, model).await,
        "structured" => genai::run_structured_demo(&client, model).await,
        _ => genai::run_chat_demo(&client, model).await,
    }
}
