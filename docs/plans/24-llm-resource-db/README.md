# 计划 24：LLM 资源数据库化（llm_providers / llm_models）

> 决策依据：[ADR-033](../../../decisions/033-llm-resource-db-provisioning.md)
> 关联决策：ADR-031（agent 资源资产模型）、ADR-032（对话按会话绑定 Agent）
> 验收：`cargo check --all-targets` 通过 + `cargo test --lib` 通过 + `cargo clippy` 无告警 + `facai-selfcheck` 通过；openapi.yaml 含新端点。

## 目标

一句话：新增 `llm_providers` / `llm_models` 两张表承载多 LLM 源，`api-key` 用 RSA 非对称加密（gateway 能写不能读、agent 能读不能写），agent/conversation 的 model 参数改为 `model_id`，模型解析全链路收敛到 DB（含 `is_default` 兜底），配置文件不再提供 LLM 调用资源。

验证方式：`cargo check --all-targets && cargo test --lib && cargo clippy -- -D warnings`。

## 架构总览

```
src/
├── shared/
│   ├── auth/mod.rs          ← 步骤1：新增 RSA-OAEP 加密(公钥)/解密(私钥)
│   ├── config/loader.rs     ← 步骤6：移除 agent.llm / LlmConfig；新增 [llm] RSA 密钥段
│   ├── models/llm.rs        ← 步骤3：llm_providers / llm_models Entity（新文件）
│   ├── schema/llm.rs        ← 步骤3：ProviderMeta / ModelMeta / Create/Update 请求 / ModelOption（新文件）
│   ├── schema/agent.rs      ← 步骤3：AgentMeta.model → model_id: i64；Create/Update agent.model → model_id
│   └── schema/chat.rs       ← 步骤3：Conversation.model → model_id: i64；create 请求 model → model_id
├── agent/
│   ├── provider/mod.rs      ← 步骤2/6：ResolvedLlmEndpoint；endpoint_from_env；build_provider_from_endpoint
│   ├── provider/core.rs     ← 步骤6：build_client / GenaiProvider 改接 ResolvedLlmEndpoint
│   ├── llm/mod.rs           ← 步骤5（新模块）：resolve_llm_endpoint（is_default 兜底 + join provider + 解密 api_key）
│   ├── mod.rs               ← 步骤5：注册 llm 模块；改造 resolve_runtime_cfg 产出 ResolvedLlmEndpoint
│   └── repl.rs              ← 步骤6/9：new_persistent / new_in_memory 接线
├── worker/mod.rs            ← 步骤9：execute_job_inner 透传 private key
├── gateway/
│   ├── middleware/auth.rs   ← 步骤7：SUPER_ADMIN_PATHS 增 "/llm"
│   ├── handler/business/llm.rs ← 步骤7/8（新文件）：超管 provider/model CRUD + set-default；登录用户 /models
│   └── router.rs            ← 步骤7/8：注册 llm Namespace + /models 独立路由 + openapi stub
└── migration/
    └── m20260826_000001_llm_resources.rs  ← 步骤4（新文件）：建表 + model 列改型
```

## 步骤索引

| 步骤号 | 文件 | 内容摘要 | 依赖 |
|--------|------|---------|------|
| 01 | [01-rsa-crypto.md](./01-rsa-crypto.md) | shared/auth 新增 RSA-OAEP 加密/解密（gateway 持公钥、agent 持私钥） | 无 |
| 02 | [02-endpoint-env-config.md](./02-endpoint-env-config.md) | 定义 `ResolvedLlmEndpoint` 运行时端点结构 + `endpoint_from_env`（CLI 用，读不到 panic） | 01 |
| 03 | [03-entities-data-layer.md](./03-entities-data-layer.md) | llm_providers / llm_models Entity + schema DTO + db reader/operator；Agent/Conversation model→model_id | 无 |
| 04 | [04-migration.md](./04-migration.md) | 建两表；agent_defs.model、chat_conversations.model 改为 model_id(bigint) | 03 |
| 05 | [05-resolver.md](./05-resolver.md) | `agent/llm` resolve_llm_endpoint（model_id→端点，is_default 兜底，解密）；resolve_runtime_cfg 改选 model_id | 03、04 |
| 06 | [06-provider-from-endpoint.md](./06-provider-from-endpoint.md) | provider 构造/`build_client` 改接端点；移除 `agent.llm`/`LlmConfig`，新增 `[llm]` 密钥；demo/内存模式走 env | 02、05 |
| 07 | [07-gateway-admin-api.md](./07-gateway-admin-api.md) | 超管 provider/model CRUD（create 用公钥加密）+ set-default 事务 + `/llm` 超管登记 | 01、03、04 |
| 08 | [08-gateway-model-list.md](./08-gateway-model-list.md) | 登录用户可见 `/models` 列表（三字段） | 03、04 |
| 09 | [09-assembly-tests-contract.md](./09-assembly-tests-contract.md) | worker/repl 装配接线；补单测/集成；契约同步（database/api/agent spec） | 全部 |

## 依赖关系图

```
01-rsa-crypto ─┐
               ├─→ 02-endpoint-env-config ──→ 06-provider-from-endpoint
03-entities ──┼─→ 04-migration ──→ 05-resolver ──┐
               │                                  ├─→ 09-assembly-tests-contract
01-rsa-crypto ─┤                                  │
03-entities ───┴─→ 07-gateway-admin-api ─────────┤
               └─→ 08-gateway-model-list ────────┘

可并行：01 / 03 无前置可并行开发；07、08 依赖 01/03/04 可并行。
```

## 约定

- 依赖方向：`agent → shared`、`gateway → shared`，`use crate::` 只往下走（红线）。
- 复用决策（ADR-033 延续 + facai-plan 复用树）：**不另造平行类型**——`ResolvedLlmEndpoint` 是唯一运行时端点载体；RSA 复用 `shared/auth`（已有 base64 + 对称加密，新增非对称）；provider 构造复用现 `build_client` 逻辑改为接收端点。
- 权限：`/llm*` 详细读写仅超管（SUPER_ADMIN_PATHS），`/models` 登录用户可见（不走超管前缀）。
- DB 列与 DTO 类型对齐：`model_id` DB 为 `bigint`（雪花），DTO 用 `i64` 并雪花 string 序列化。
- 加密：provider 创建时 gateway 用 RSA 公钥加密 api-key 落库；运行时 agent/worker 用私钥解密。
- 注释与命名：中文注释、`entity_base_with_tenant!` 宏、`base::next_id()`/`now_millis()`。