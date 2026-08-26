# 步骤 6：Provider 构造改接端点 + 配置迁移（移除 agent.llm / 新增 [llm]）

> 文件：`src/agent/provider/mod.rs`、`src/agent/provider/core.rs`、`src/shared/config/loader.rs`、`config.toml`、`config.example.toml`
> 依赖：[步骤 1](./01-rsa-crypto.md)、[步骤 2](./02-endpoint-env-config.md)、[步骤 5](./05-resolver.md)

---

## 目标

让 provider 构造链路从「读 `LlmConfig` 配置」彻底切到「读 `ResolvedLlmEndpoint`」；移除配置中的 `agent.llm` / `LlmConfig`（配置文件不再提供 LLM 调用资源），新增 `[llm]` 段承载 RSA 公私钥按角色分发。

---

## 模块结构

```
src/agent/
├── provider/core.rs    ← build_client 改接 ResolvedLlmEndpoint；GenaiProvider::from_endpoint
├── provider/mod.rs     ← 删除 build_provider(cfg:&LlmConfig)/build_provider_with_model；
│                         新增 build_provider_from_endpoint；新增 endpoint_from_env 组装入口
src/shared/config/
├── loader.rs           ← 移除 AgentConfig.llm / LlmConfig；新增 [llm] LmmConfig？→ RsKeyConfig
config.toml / config.example.toml  ← 新增 [llm] 段（public-key-pem / private-key-pem）
```

---

## 核心定义

```rust
// ── provider/core.rs ──────────────────────────────────────────
/// 从运行时端点构造 genai Client（由原 build_client(&LlmConfig) 改造）
pub(crate) fn build_client(ep: &ResolvedLlmEndpoint) -> anyhow::Result<Client> {
    // provider_to_adapter(ep.provider) / Endpoint(ep.base_url) / AuthData(ep.api_key) / ModelIden(ep.model)
}

impl GenaiProvider {
    /// 从 ResolvedLlmEndpoint 构造
    pub fn from_endpoint(ep: &ResolvedLlmEndpoint) -> anyhow::Result<Self> { ... }
}

// ── provider/mod.rs ───────────────────────────────────────────
/// 删除：
//   pub fn build_provider(cfg: &LlmConfig) -> Box<dyn LlmProvider>
//   pub fn build_provider_with_model(cfg, model_override) -> Box<dyn LlmProvider>
/// 新增：
pub fn build_provider_from_endpoint(ep: &ResolvedLlmEndpoint) -> anyhow::Result<Box<dyn LlmProvider>> {
    Ok(Box::new(core::GenaiProvider::from_endpoint(ep)?))
}
/// demo 调度入口改接 env 端点
pub async fn run_demo(endpoint: &ResolvedLlmEndpoint, demo: &str) -> ... { ... }

// ── shared/config/loader.rs ────────────────────────────────────
移除 AgentConfig.llm: LlmConfig 字段与 LlmConfig 结构体。

/// [llm] RSA 密钥配置段（ADR-033 决策 2：密钥按角色加载，写入配置文件）
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct LlmKeyConfig {
    /// RSA 公钥 PEM（gateway 写侧：加密 api-key；可空——gateway 不持私钥）
    #[serde(rename = "public-key-pem", default, skip_serializing_if = "Option::is_none")]
    pub public_key_pem: Option<String>,
    /// RSA 私钥 PEM（agent/worker 读侧：解密 api-key；可空——读侧不持公钥）
    #[serde(rename = "private-key-pem", default, skip_serializing_if = "Option::is_none")]
    pub private_key_pem: Option<String>,
}
AppConfig 增加:  #[serde(default, skip_serializing_if = "Option::is_none")] pub llm: Option<LlmKeyConfig>,
EXEMPT_FIELDS 增补: "llm.public-key-pem" / "llm.private-key-pem"（可空，按角色加载）。
```

---

## 调用关系

```
gateway(写侧)   ── cfg.llm.public_key_pem  ──▶ rsa_encrypt_public（步骤6对应步骤7 handler）
worker/agent(读侧) ── cfg.llm.private_key_pem ──▶ resolve_llm_endpoint（步骤5）→ 解密
agent repl demo/内存 ── endpoint_from_env ──▶ ResolvedLlmEndpoint ──▶ build_provider_from_endpoint
```

---

## 设计要点

1. **`LlmConfig` 连根拔除**：既有 `build_provider` / `build_provider_with_model` / `run_demo(cfg:&LlmConfig)` 全部改为接收 `ResolvedLlmEndpoint` 或 `Option<&str>` 派生端点；任何残留 `use LlmConfig` 编译期强制移除，保证「配置文件不再提供 LLM 调用资源」（ADR-033 决策 5 落定）。
2. **`[llm]` 段公私钥可选 + 角色加载**：两个 PEM 都是 `Option`，因单进程只加载所需一把；validate 递归对 `Option` 的 None 豁免，无需进 EXEMPT（null 非空串不走非空校验）——但显式列入 EXEMPT 以文档化意图。gateway 进程不得加载私钥、agent/worker 进程不得加载公钥（ADR-033 决策 2 硬隔离）。
3. **新增配置字段三处同步**（coding-rule §6）：`loader.rs` + `config.toml` + `config.example.toml` 缺一不可；移除 `agent.llm` 时同步删三处。
4. **`build_provider_from_endpoint` 是唯一 Provider 工厂**：DB 源（步骤5产出端点）与 env 源（步骤2产出端点）都走它，消除双源装配分叉（延续 ADR-032 决策 4「消除 CLI/worker 装配分叉」精神）。
5. **demo 调度改接 env**：`run_demo` 不再读 `cfg.agent.llm`，改由 CLI 调用 `endpoint_from_env` 得到端点传入。

**验收**：全项目无 `LlmConfig` 残留引用（`grep -rn LlmConfig src/` 出空）；`[llm]` 公私钥可空、gateway 只读公钥、agent 只读私钥；`cargo check --all-targets` 通过。