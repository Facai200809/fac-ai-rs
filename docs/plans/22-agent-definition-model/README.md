# Plan 22：用户自定义 Agent 与资源资产模型

> 依据：ADR-031（[decisions/031-agent-resource-asset-model.md](../../../decisions/031-agent-resource-asset-model.md)）
> 契约：spec/agent-contract.md §12（本轮随 ADR 同步）

## 目标

将"用户自定义 agent"落地为一等资源资产：新增 agent 定义实体 + agent↔skill/agent↔mcp 绑定关系，补齐 `owner_user_id` 个人所有权与 skill/mcp 可见性枚举（mcp 不上市场），并让运行时装配从"按租户全量"改为"按 agent 绑定集"（skill 运行时拷贝进 conversation 沙箱）。

**验收命令**：`cargo test` 全部通过；`cargo clippy` 无新增告警；`bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh` 通过。

## 架构总览

```
src/
├── shared/models/agent.rs              ← 新增 agent_def / 两张绑定表 entity；agent_skill、agent_mcp_server 增列
├── shared/schema/agent.rs  (新)        ← AgentMeta / Visibility / AgentDef 聚合 DTO
├── shared/schema/skill.rs, mcp.rs      ← SkillMeta / McpServerMeta 增 visibility
├── migration/m20260822_000001_*.rs     ← 建 agent_defs / agent_skill_bindings / agent_mcp_bindings，改两表，加 conversation.agent_id
│
├── agent/external/agentdef/            ← (新) 运行时装配读取：resolve + 运行时拷贝（仅 agent 层用）
│   ├── mod.rs        resolve_def() + materialize_skills()
│   └── store.rs      绑定集查询（join 关联表 → skill/mcp 元数据）
│
├── agent/external/skill/mod.rs         ← build_manager 增 "仅绑定集 + 已物化"装配入口
├── agent/external/mcp/mod.rs           ← load_and_register 增绑定集过滤入口
├── agent/mod.rs                        ← build_persistent_engine 解析 conversation.agent_id → AgentDef → 绑定装配
├── agent/loop_engine.rs                ← enable_mcp 增可选绑定集
│
└── gateway/handler/business/           ← agent 定义 CRUD + bind（shared/db 泛型，沿 skill.rs 先例）
    ├── agent.rs        (新)
    └── skill.rs, mcp.rs                ← 补 visibility / owner 管理
```

分层与依赖方向（遵循 ARCHITECTURE.md §3.1）：gateway 用 `shared/models` + `shared/db` 泛型做管理 CRUD（不 import 应用层）；`agent/external/agentdef/` 只被 agent 层装配路径使用；跨层领域类型（AgentMeta/Visibility）放 `shared/schema`。

## 步骤索引

| 序号 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 01 | `01-db-entities-migration.md` | agent_defs + 两张绑定表实体；agent_skills/agent_mcp_servers 增 owner/visibility；conversation.agent_id；迁移脚本 | - |
| 02 | `02-shared-schema-dto.md` | AgentMeta/Visibility/AgentDef DTO；SkillMeta/McpServerMeta 增 visibility | 01 |
| 03 | `03-gateway-agent-crud.md` | 管理 CRUD：agent 定义 + 绑定 + 可见性（gateway handler + router） | 01,02 |
| 04 | `04-agentdef-assembly-query.md` | 运行时绑定集查询 resolve_def + 由 DB 行还原 skill/mcp 元数据 | 01,02 |
| 05 | `05-runtime-skill-copy.md` | 绑定 skill 运行时拷贝进 conversation 沙箱 + 跟随式更新 | 04 |
| 06 | `06-mcp-binding-assembly.md` | mcp 装配按绑定集过滤（load_and_register 增 agent 形态） | 04 |
| 07 | `07-engine-integration.md` | build_persistent_engine 解析 agent_id → AgentDef → 绑定装配 + system_prompt；enable_mcp 绑定集 | 05,06 |
| 08 | `08-tests-acceptance.md` | 单测 + selfcheck / 契约同步 | 01-07 |

**可并行**：03 与 04/05/06/07 无强耦合，可并行（03 依赖 schema；04-07 只读装配）。柴立：01→02 必序；04→05、06→07 必序。

## 依赖关系图

```
01-db-entities-migration
   └─ 02-shared-schema-dto ─┬─ 03-gateway-agent-crud        (并行)
                            ├─ 04-agentdef-assembly-query
                            │      ├─ 05-runtime-skill-copy
                            │      └─ 06-mcp-binding-assembly
                            │             └─ 07-engine-integration
                            └─ 08-tests-acceptance (依赖 01-07)
```

## 约定

- **依赖方向**：agent → shared；gateway → shared（`use crate::shared::*`），不 import 应用层；应用层间经 shared 中转。新建模块需在对应 `mod.rs` 登记。
- **import**：跨模块绝对路径 `use crate::shared::...`。
- **实体**：沿用 `base.rs` 宏（`id/tenant_id/created_at/updated_at/deleted_at`），表名全小写下划线。
- **命名**：Rust 代码 English 标识符；注释中文；表名/列名 snake_case。
- **契约**：改表后同步 database-contract.md（新增表/列登记），改装配行为后对照 agent-contract.md §12 保持 MUST/SHOULD 一致。
- **复用铁律**：凡 shared/models、shared/db 已有相近实现优先复用；new DTO 进 shared/schema；不重复建平行的消息/实体类型。