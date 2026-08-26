# 步骤 5：运行时模型解析器（agent/llm 模块）

> 文件：`src/agent/llm/mod.rs`（新）+ `src/agent/mod.rs`（登记模块 + 改造 resolve_runtime_cfg）
> 依赖：[步骤 3](./03-entities-data-layer.md)、[步骤 4](./04-migration.md)（表与列已就绪）、[步骤 1](./01-rsa-crypto.md)

---

## 目标

新增 `agent/llm` 模块承载 **model_id → LLM 端点** 的解析：联表 `llm_models` + `llm_providers`，用 RSA 私钥解密 api-key，产出的 `ResolvedLlmEndpoint`（步骤 2）供 provider 构造。同时把 `resolve_runtime_cfg` 的模型选择从字符串改为 **model_id**，缺省时收敛到 `is_default` 兜底模型（ADR-033 决策 5/6）。

---

## 模块结构

```
src/agent/
├── llm/mod.rs                  ← 新增：resolve_llm_endpoint（DB 解析 + 解密 + is_default 兜底）
├── mod.rs                      ← 登记 pub mod llm; 改造 resolve_runtime_cfg 产出 model_id
```

---

## 核心定义

```rust
// ── agent/llm/mod.rs ──────────────────────────────────────────
/// 依据 model_id 解析 LLM 运行时端点（ADR-033 决策 5）
///
/// - `model_id = Some(id)`：查该模型 + join provider，解密 api_key。
///   * 命中联表成端点；未命中/软删/provider 软删 → Err（用户显式选了它，不静默回退）
/// - `model_id = None`：查 `is_default = true` 的兜底模型；无默认模型 → Err（无兜底目标）
pub async fn resolve_llm_endpoint(
    db: &sea_orm::DatabaseConnection,
    model_id: Option<i64>,
    private_key_pem: &str,
) -> anyhow::Result<crate::agent::provider::ResolvedLlmEndpoint> { ... }

// ── agent/mod.rs：AgentRuntimeCfg 改型 ─────────────────────────
pub(crate) struct AgentRuntimeCfg {
    // ... 既有字段不变 ...
    /// 模型选择改为 model_id（ADR-033 决策 5）；Some = 显式指定，None = is_default 兜底
    pub model_id: Option<i64>,      // 取代原 model_override: Option<String>
}
```

`resolve_runtime_cfg`（worker 在线链路主装配源）模型选择链更新：

```
绑定且 agent.model_id 非空  → model_id = Some(agent.model_id)
绑定但 agent.model_id 为空  → Err（强约束，ADR-032 决策 3）
未绑定 → conversation.model_id 非空 → Some；否则 → None（交由 is_default 兜底）
```

---

## 调用关系

```
worker/repl 装配 ── resolve_runtime_cfg ──▶ AgentRuntimeCfg { model_id }
        │  (model_id: Option<i64>)
        └─▶ agent::llm::resolve_llm_endpoint(db, model_id, private_key_pem)
                  │  联表 llm_models ⋈ llm_providers + rsa_decrypt_private
                  ▼
            ResolvedLlmEndpoint ──▶ build_provider_from_endpoint (步骤6)
```

---

## 设计要点

1. **解析与装配分层**：`resolve_runtime_cfg` 只决定「选哪个 model_id」（决策链），不碰 DB 联表；`agent/llm::resolve_llm_endpoint` 专职「model_id→端点」（数据获取）。职责单一，便于单测各自。
2. **显式指定的 model_id 命中失败 → Err，不静默回退**：与 ADR-032 决策 3「绑定 model 必填、不静默回退」语义一致——用户显式选了某模型，若它不可用应直接暴露错误而非偷偷换默认。
3. **`model_id = None` → is_default 兜底（ADR-033 决策 6）**：取代原「配置文件 `cfg.agent.llm` 全局兜底」；DB 不可用或无默认模型时明确报错并进入可靠性与测试覆盖（ADR 负面后果缓解）。
4. **私钥仅读侧进程持有**：`private_key_pem` 参数由 worker/agent（读侧）传入，gateway 侧调用此函数时不持有私钥；私钥来自步骤 6 新增 `[llm]` 配置段。
5. **光泽复用**：联表查询用 `db` 泛型 `reader`；api_key 解密复用步骤 1 `rsa_decrypt_private`，不重复实现 RSA。

**验收**：模型解析单测覆盖「绑定/未绑定/兜底/未知 model_id/无默认模型」各分支；`resolve_runtime_cfg` 返回 model_id 而非字符串；存量测试更新。