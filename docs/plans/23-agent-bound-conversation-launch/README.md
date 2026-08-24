# Plan 23：对话启动按会话绑定 Agent

> 依据：ADR-032（[decisions/032-agent-bound-conversation-launch.md](../../../decisions/032-agent-bound-conversation-launch.md)）
> 关联：ADR-031（agent 定义模型，本计划的运行时装配复用其 `resolve_def` / `materialize_skills` / `enable_mcp(bound)`）

## 目标

让**线上 `/chat` 链路**（worker 经 `AgentSession::new_persistent`）真正支持按会话绑定 agent：创建对话时绑定 `agent_id`，运行时按绑定装配 agent 的 skill / mcp / model / custom_system_prompt；未绑定则维持现状（租户全量 mcp/skill + `conversation.model`→全局默认 + MASTER prompt）。**本轮范围只做 worker 在线链路；CLI 调试路径（`build_persistent_engine`，已有绑定装配且用户界定为调试用）不改。**

**验收命令**：`cargo test` 全部通过；`cargo clippy` 无新增告警；`bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh` 通过。

## 架构总览

```
src/
├── shared/schema/chat.rs              ← CreateConversationRequest 增 agent_id；Conversation DTO 暴露 agent_id（复用 serialize_opt_snowflake_id）
│
├── agent/provider/mod.rs              ← 新增 build_provider_with_model（模型覆盖）
├── agent/store.rs                     ← ConversationContext 增 model 缓存 + model() 访问
├── agent/mod.rs                       ← 新增 AgentRuntimeCfg + resolve_runtime_cfg()（worker 装配决策；不改 build_persistent_engine）
├── agent/repl.rs                      ← AgentSession::new_persistent 吃 resolver，装配绑定的 skill/mcp/model/prompt
│
└── gateway/handler/business/conversation.rs  ← create 改独立 async handler，校验 agent 归属后写入 agent_id
```

依赖方向遵循 ARCHITECTURE.md §3.1：`agent → shared`；`gateway → shared`。跨层领域类型放 `shared/schema`；`AgentRuntimeCfg` / resolver 是 worker 装配私有的决策，留在 `agent` 层。

## 步骤索引

| 序号 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 01 | `01-create-request-and-handler.md` | `CreateConversationRequest.agent_id`；`Conversation` DTO 暴露 agent_id；create 改独立 async handler 校验 agent 归属后落库 | - |
| 02 | `02-provider-model-override.md` | `build_provider_with_model(cfg, Option<&str>)` 模型覆盖 helper | - |
| 03 | `03-runtime-cfg-resolver.md` | `ConversationContext.model` 缓存；`AgentRuntimeCfg` + `resolve_runtime_cfg()`（归属校验 + 模型优先级 + prompt/预算）；`build_persistent_engine` 本轮不动 | 02 |
| 04 | `04-persistent-session-agent-binding.md` | `AgentSession::new_persistent` 吃 resolver + 模型覆盖 + 绑定 skill/mcp 装配 | 03 |
| 05 | `05-tests.md` | 单测（resolver / provider 覆盖 / create handler）；集成 worker 绑定 agent | 01-04 |
| 06 | `06-contract-and-verify.md` | api/database-contract 同步 + selfcheck / 验收 | 01-05 |

**可并行**：01 ∥ 02 无依赖。03 依赖 02；04 依赖 03；05/06 依赖全部。

## 依赖关系图

```
01-create-request-and-handler ──┬── 05-tests
02-provider-model-override ─────┤
        └── 03-runtime-cfg-resolver ──┐
                 └── 04-persistent-session-agent-binding ──┬── 06-contract-and-verify
                                                           └── 05-tests
```

## 约定

- **依赖方向**：`agent → shared`；`gateway → shared`（`use crate::shared::*`），不 import 应用层；应用层间经 shared 中转。新增模块在对应 `mod.rs` 登记。
- **import**：跨模块绝对路径 `use crate::shared::...`。
- **复用铁律**：复用已有 `resolve_def` / `materialize_skills` / `build_skills_for_bound` / `enable_mcp(bound)` / `build_registry`；新类型仅 `AgentRuntimeCfg`（agent 私有）与若干签名扩展。不做平行实现。
- **模型优先级**（ADR-032 决策 3）：`agent.model`（绑定且必填非空）> `conversation.model`（未绑定时）> `cfg.agent.llm.model`。绑定且 agent.model 为空 → 装配期报错，不得静默回退。
- **归属校验**（ADR-032 决策 1 安全约束）：绑定 agent 必须 `tenant_id == conversation.tenant_id` 且 `(owner_user_id == conversation.user_id || owner_user_id == 0)`。
- **命名 / 注释**：Rust English 标识符，注释中文，公开函数 `///`；表名/列 snake_case。
- **契约**：改 `shared/schema/chat.rs` 后对照 `spec/api-contract.md`（conversation create 请求/响应字段）、`spec/database-contract.md`（conversation.agent_id 已在，无新增列即幂等）；装配行为对照 `spec/agent-contract.md` §12 保持 MUST/SHOULD 一致。