# 步骤 04：agentdef 运行时装配查询（绑定集 resolve）

> 文件：`src/agent/external/agentdef/mod.rs`（新）、`src/agent/external/agentdef/store.rs`（新）、`src/agent/external/mod.rs`（登记）
> 依赖：[步骤 01](./01-db-entities-migration.md)、[步骤 02](./02-shared-schema-dto.md)
> 契约：spec/agent-contract.md §12.3（装配取仅绑定集、存储单原本）

---

## 目标

在 agent 层提供"按 agent 绑定集"的运行时装配读取：给定 agent_id，解析出 `AgentDef`（绑定 skill + mcp 的元数据聚合），并把 skill 原本的位置（含跨租户市场订阅）定位出来，供步骤 05 运行时拷贝使用。

---

## 模块结构

```
src/agent/external/
├── agentdef/
│   ├── mod.rs      ← pub 入口：resolve_def()；对外只暴露 AgentDef
│   └── store.rs    ← 绑定集查询（join 关联表 + 资源表），DB 行 → shared/schema Meta
└── mod.rs          ← 登记 pub mod agentdef;
```

---

## 核心定义

```rust
// src/agent/external/agentdef/mod.rs
/// 解析一个 agent 的完整能力面（绑定 skill + mcp 的元数据）
///
/// - `agent_id 存在但必 disabled/软删` → Ok(None)（调用方走降级）；
/// - 绑定查询结果中丢失的 skill/mcp（原被删）→ warn 并跳过（单点不阻断）；
/// - `db` 必须有值（运行时装配均持久化模式）。
pub async fn resolve_def(
    db: &sea_orm::DatabaseConnection,
    agent_id: i64,
) -> anyhow::Result<Option<AgentDef>> { ... }
```

```rust
// src/agent/external/agentdef/store.rs —— 绑定集查询
use crate::shared::models::agent::{agent_def, agent_skill_binding, agent_mcp_binding};
use crate::shared::models::agent::{agent_skill, agent_mcp_server};

/// agent_defs 行 → AgentMeta
fn model_to_meta(m: &agent_def::Model) -> AgentMeta { ... }

/// 绑定 skills（跨租户：skill 行不要求 tenant 匹配——市场订阅的原本可能属于其他 owner/tenant）
pub async fn load_bound_skills(
    db: &DatabaseConnection, agent_id: i64,
) -> anyhow::Result<Vec<SkillMeta>> { ... }
    // 1. agent_skill_bindings where agent_id → skill_ids
    // 2. agent_skills where id in skill_ids and deleted_at is null → SkillMeta（含 owner_user_id/visibility/base_dir）
    // 3. 复用 schema::skill::SkillMeta::from 转换（缺字段 safe）

/// 绑定 mcp（仅本租户语义在绑定校验已保证；此处按 mcp_server_id 取行）
pub async fn load_bound_mcps(
    db: &DatabaseConnection, agent_id: i64,
) -> anyhow::Result<Vec<McpServerMeta>> { ... }
```

---

## 调用关系

```
LoopEngine 首轮装配（步骤 07）
   └─ agentdef::resolve_def(db, agent_id)
        ├─ store::load_bound_skills → SkillMeta{base_dir=原本位置}
        └─ store::load_bound_mcps   → McpServerMeta{name,endpoint,...}
        └─ 返回 AgentDef{meta, skills, mcps}
   └─ 交给步骤 05（skill 拷进沙箱）与步骤 06（mcp 绑定过滤）
```

---

## 设计要点

1. **绑定表的 skill/mcp 查询不限定 tenant**（跨租户市场订阅）——这是 ADR-031 决策 5 与 ADR-008 供给模型的分水岭：skill `base_dir` 直指**原作者原本位置**（存储单原本，不复制分发），真正的隔离靠步骤 05 运行时拷贝。
2. **单点失败不阻断**：某绑定 skill 的原主被删除/不可读 → `warn` 跳过，不影响其余绑定装配（对齐 mcp 装配的单点失败策略）。
3. **agent 被禁用/软删 → 返回 `Ok(None)`**：由装配方（步骤 07）降级为"无 agent 绑定"现状行为，保证存量对话不受影响。
4. **agentdef 模块只读**：仅做装配读取，不做任何写；写全在管理路径（步骤 03）。
5. **落 agent 层而非 shared**：本查询绑定具体 Entity（`agent_skill_binding` 等），属"绑定具体 Entity 的高层 store"先例（对齐 `agent/external/*/store.rs`），不放进 shared/db 泛型层。