# 步骤 9：装配接线 + 测试 + 契约同步（收尾）

> 文件：`src/agent/repl.rs`、`src/worker/mod.rs`、`SPEC 契约（database/api/agent/auth）`、`openapi.yaml`、`docs/plans/24-llm-resource-db/`（本计划）
> 依赖：全部前置步骤

---

## 目标

把 DB 解析链路与解析出的端点接线到 worker/repl 装配主路径；补齐单元/集成测试（含活体 PG）；同步行为契约（database/api/agent/auth spec）与 OpenAPI 文档，作为整个计划验收。

---

## 模块结构

```
src/
├── worker/mod.rs   ← execute_job_inner 按 AgentRuntimeCfg.model_id 解析端点并透传私有密钥
├── agent/repl.rs   ← new_persistent 装配接私钥解密；CLI 走 env 端点
测试（补齐）：
├── src/agent/llm/…   ← resolve_llm_endpoint 各分支单测（活体 PG 标 #[ignore]）
├── src/gateway/.../llm.rs tests ← provider/model CRUD + set-default 单测
└── integration/         ← 数据层/装配 e2e（在 integration/mod.rs 登记）
契约：
├── spec/database-contract.md ← 两新表登记
├── spec/api-contract.md     ← /llm* 超管端点 + /models 三字段端点
├── spec/agent-contract.md   ← 运行时模型解析/model_id 装配
└── spec/auth-contract.md    ← SUPER_ADMIN_PATHS 增 /llm
```

---

## 核心定义（装配接线伪代码）

```rust
// ── worker/mod.rs：在线链路按 model_id 解析端点 ──
let runtime_cfg = agent::resolve_runtime_cfg(&ctx, cfg.agent.max_turns, cfg.agent.max_cost_usd).await?;
let private_pem = cfg.llm.as_ref().and_then(|k| k.private_key_pem.as_deref())
    .ok_or_else(|| anyhow::anyhow!("缺少 [llm] private-key-pem，无法解析模型端点"))?;
let endpoint = agent::llm::resolve_llm_endpoint(ctx.db(), runtime_cfg.model_id, private_pem).await?;
let provider = agent::provider::build_provider_from_endpoint(&endpoint)?;
// 后续 loop_engine::new(provider, ...)

// ── agent/repl.rs ──
pub async fn new_persistent(...) {
    // 绑定会话按 resolve_runtime_cfg → resolve_llm_endpoint(model_id, private_pem) → provider
}
pub async fn new_in_memory(...)  // CLI/demo：endpoint_from_env() → provider
```

---

## 调用关系

```
worker/agent(读侧, 私钥) ── resolve_runtime_cfg(model_id) ── resolve_llm_endpoint ──▶ 端点 ──▶ provider ──▶ LoopEngine
CLI/demo(env, 不连 DB)   ── endpoint_from_env() ──▶ 端点 ──▶ provider
gateway(写侧, 公钥)      ── create provider → 公钥加密落库（步骤7）
```

---

## 设计要点

1. **worker 透传私钥装配**：worker 在线链路把 `cfg.llm.private_key_pem` 注入 `resolve_llm_endpoint`——读侧唯一来源；缺私钥明确报错不静默走 env，避免「DB 路径却用环境变量」的语义漂移。
2. **CLI/demo 保持 env 端点**：`new_in_memory`/`run_demo` 走 `endpoint_from_env`（步骤 2），不依赖 DB 与私钥，符合「CLI 读不到环境变量直接 panic」的用户要求。
3. **测试补齐重点**：`resolve_llm_endpoint` 覆盖「显式 model_id / is_default 兜底 / 未知模型 / 无默认」；gateway CRUD 与 set-default 事务唯一性；登录 /models 最小字段。活体 PG 用例标 `#[ignore]`（对齐既有约定）；集成测试在 `integration/mod.rs` 登记。
4. **契约同步走 facai-contract**：新增两表/端点/超管白名单/schema 改型均为契约级变更，须分别在 database/api/agent/auth spec 登记；`facai-selfcheck` 会自动修补确定性项，非确定性项语义判断后手动同步。
5. **最终验收命令**：`cargo check --all-targets && cargo test --lib && cargo clippy -- -D warnings` + `bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh` + `gen-doc`（openapi.yaml 含新端点）。

**验收**：全链路端到端跑通——gateway 超管配置 provider/model → set-default → 绑定 agent（model_id）→ worker 在线推理成功；CLI env 模式可离线推理；契约与 openapi.yaml 各 spec 同步完成。