# 步骤 5：测试

> 文件：`src/test/unit/agent_runtime_cfg.rs`（新）、`src/test/unit/provider.rs`、`src/test/unit/chat_handler.rs`、`src/test/integration/worker_smoke.rs`、`src/test/unit/mod.rs`
> 依赖：[步骤 1](./01-create-request-and-handler.md)-[步骤 4](./04-persistent-session-agent-binding.md)

---

## 目标

覆盖本计划全部功能点：resolver 的模型优先级/归属/空 model 强约束、provider 模型覆盖、create handler 的 agent_id 落库与归属校验、worker 持久化会话绑定 agent 的端到端装配。遵循 [test-rule.md](../../../.agents/rules/test-rule.md) 归口到 `src/test/`，按功能点拆文件，不污染业务源码。

---

## 模块结构

```
src/test/
├── unit/
│   ├── agent_runtime_cfg.rs   ← (新) resolve_runtime_cfg 各分支
│   ├── provider.rs            ← (改) build_provider_with_model 模型覆盖
│   ├── chat_handler.rs        ← (改/增) create 带 agent_id 落库 + 归属校验
│   ├── agentdef.rs / session.rs ← (如已具备) 复用既有 fixture
│   └── mod.rs                 ← 登记 agent_runtime_cfg
└── integration/
    └── worker_smoke.rs        ← (增) 绑定 agent 的 run 装配场景
```

---

## 核心定义（测试断言点，非生产代码）

```rust
// src/test/unit/agent_runtime_cfg.rs
mod tests {
    // fixture：可构造已放入 DB 的 agent_defs + conversation（复用 agentdef.rs / db fixture，不重复建表）

    /// 未绑定会话 → agent_def None；model_override 取 conversation.model
    #[test] fn 未绑定_降级为现状并在实现 _model_override() { /* ctx.model 非空 → Some */ }

    /// 未绑定且 conversation.model 为空 → model_override None
    #[test] fn 未绑定_空model回退全局默认() { ... }

    /// 绑定 agent + 非空 model → 覆盖其 model，共享 conversation.model 被忽略
    #[test] fn 绑定agent_模型优先于会话model() { ... }

    /// 绑定 agent + 空 model → Err（强约束，不静默回退）
    #[test] fn 绑定agent空model_报错() { /* assert!(result.is_err()) */ }

    /// 绑定他人/他租户 agent（create 未拦截的深路径）→ warn 降级为未绑定
    #[test] fn 绑定越权agent_降级为未绑定() { ... }

    /// 绑定已禁用 agent → resolve_def 降级 None → 未绑定路径
    #[test] fn 绑定禁用agent_降级未绑定() { ... }

    /// base_prompt / 预算覆盖来自 AgentRuntimeCfg
    #[test] fn 预算取agent非零值() { ... }
}
```

```rust
// src/test/unit/provider.rs  追加：
#[test] fn build_provider_with_model_覆盖非空模型() { ... }
#[test] fn build_provider_with_model_none或空串用cfg默认() { ... }
```

```rust
// src/test/unit/chat_handler.rs 追加：
#[test] fn create_conversation_绑定agent落库() { /* body.agent_id → 落库后读取 agent_id 一致 */ }
#[test] fn create_conversation_绑定他人agent_422拒绝() { /* 越权 agent → ApiError::Validation */ }
#[test] fn create_conversation_绑定禁用agent_422拒绝() { ... }
#[test] fn create_conversation_不传agent_id_维持现状() { ... }
```

```rust
// src/test/integration/worker_smoke.rs 追加（对齐既有 worker_smoke 装配）：
#[test] fn worker_绑定agent的run_装配其skill_mcp_model() { /* 建 agent+绑定+conversation.agent_id → 跑 run，断言 provider model / 绑定 skill/mcp 反映在 engine */ }
```

---

## 调用关系

```
单测（src/test/unit/）
  agent_runtime_cfg.rs → resolve_runtime_cfg（mock/DB 夹具）
  provider.rs          → build_provider_with_model
  chat_handler.rs      → create_conversation（route handler 单测）
集成（src/test/integration/）
  worker_smoke.rs      → AgentSession::new_persistent（真 DB + agent 绑定）
```

---

## 设计要点

1. **按功能点拆文件**（test-rule §2）：resolver 独立成 `agent_runtime_cfg.rs`，不塞进 `agent_core.rs` 或 `mod.rs`；provider 覆盖进既有 `provider.rs`；create 校验进既有 `chat_handler.rs`。全部在 `src/test/unit/mod.rs` / `integration/mod.rs` 登记。
2. **复用 fixture**：构造 conversation/agent_defs 沿用 `agentdef.rs` / `session.rs` 既有 DB 夹具与工厂，不重复建表；新建会话夹具如需跨功能点才上提 `unit/` 共享文件。
3. **resolver 是测试重点**（ADR-032 决策 3 的唯一落点）：模型优先级、空 model 报错、归属降级、禁用降级、预算覆盖逐分支覆盖，避免装配逻辑回归。
4. **worker_smoke 用真 DB**（集成级）：验证「create 绑定 → 持久化会话装配」全链路真实生效，而非仅单测救束到 resolver 返回值。比对未绑定会话仍走 tenant 全量装配，防分叉复发。
5. 测试内允许 `.unwrap()` / `.expect()`（test-rule §3）；运行时边界用例不得散落在业务源码。