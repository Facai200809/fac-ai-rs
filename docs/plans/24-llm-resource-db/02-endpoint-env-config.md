# 步骤 2：运行时端点结构 + CLI 环境变量装配（agent/provider）

> 文件：`src/agent/provider/mod.rs`（新增 `ResolvedLlmEndpoint` + `endpoint_from_env`）
> 依赖：[步骤 1](./01-rsa-crypto.md)（解密后的承载结构）

---

## 目标

定义**唯一的运行时端点载体** `ResolvedLlmEndpoint`（base_url / provider / model / api_key），并新增 `endpoint_from_env`——CLI / demo / 纯内存模式在不连 DB 的情况下，直接从环境变量读取 LLM 资源，**读不到直接 `panic`**（满足用户明确要求：CLI 走环境变量，缺则 panic）。

---

## 模块结构

```
src/agent/provider/
├── mod.rs        ← 定义 ResolvedLlmEndpoint + build_provider_from_endpoint + endpoint_from_env
```

---

## 核心定义

```rust
/// 运行时 LLM 端点结构（唯一载体，不另造平行类型）
///
/// - DB 源：`agent/llm::resolve_llm_endpoint` 依据 model_id 产出的端点
/// - 环境变量源：CLI/demo/内存模式经 `endpoint_from_env` 产出
#[derive(Debug, Clone)]
pub struct ResolvedLlmEndpoint {
    /// 服务 base_url（如 https://api.openai.com/v1）
    pub base_url: String,
    /// provider 适配名（openai/deepseek/anthropic/gemini/ollama，对齐 core::provider_to_adapter）
    pub provider: String,
    /// 模型名
    pub model: String,
    /// 解密后的 API key（明文仅在本次进程内存中短暂持有）
    pub api_key: String,
}

/// 从一组已解析的配置字段构造 Provider（build_client 解析层统一改接端点）
pub fn build_provider_from_endpoint(ep: &ResolvedLlmEndpoint) -> anyhow::Result<Box<dyn LlmProvider>> { ... }

/// 从环境变量装配端点（CLI / demo / 纯内存模式，不连 DB）
///
/// 读取 `LLM_BASE_URL` / `LLM_PROVIDER` / `LLM_API_KEY` / `LLM_MODEL`；
/// 任一为空或缺失 → 直接 `panic!`（用户明确要求「读不到直接 panic」）。
pub fn endpoint_from_env() -> ResolvedLlmEndpoint { ... }
```

---

## 调用关系

```
CLI/demo/内存模式 ── endpoint_from_env() ──▶ ResolvedLlmEndpoint ──▶ build_provider_from_endpoint() ──▶ Box<dyn LlmProvider>
DB 持久化模式   ── resolve_llm_endpoint()(步骤5) ──▶ ResolvedLlmEndpoint ──▶ build_provider_from_endpoint() ──▶ Box<dyn LlmProvider>
```

---

## 设计要点

1. **`ResolvedLlmEndpoint` 是全链路唯一端点载体**（复用优先铁律）：DB 解析与 env 解析两源最终都归一为同一种 `ResolvedLlmEndpoint`，后续 `build_client` 只认它，杜绝「配置源 / DB 源」两套平行实现。
2. **`provider` 字段保留适配名**：`base_url` 无法决定请求协议格式（OpenAI 兼容 vs 原生），必须显式携带 provider 名供 `provider_to_adapter` 映射（对齐现有 `core::build_client` 的 `cfg.provider`）。
3. **CLI 走环境变量 + panic**：CLI 不连 DB、不读配置文件里废弃的 `agent.llm`；资源必须由运维在环境变量注入。缺失即 panic 是强契约——静默回退会在运行时才暴露错误，panic 更早暴露配置缺陷。
4. **明文 api_key 仅短暂内存持有**：`ResolvedLlmEndpoint` 在 runtime 进程中短暂存活，仅用于构造 genai Client，不落日志（日志打印时不得含 api_key，见 coding-rule §3）。

**验收**：`endpoint_from_env` 在缺失任一环境变量时 `panic!`；设置全部变量后可构造 Provider；`build_provider_from_endpoint` 复用步骤 6 的 `core::build_client` 逻辑。