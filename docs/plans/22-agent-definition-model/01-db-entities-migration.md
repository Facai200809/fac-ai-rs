# 步骤 01：DB Entity 与迁移

> 文件：`src/shared/models/agent.rs`、`src/shared/models/chat.rs`、`src/migration/m20260822_000001_agent_definitions.rs`、`src/migration/mod.rs`
> 依赖：无（基础数据层先行）
> 同步契约：`spec/database-contract.md`（新增表/列登记）

---

## 目标

落数据层：新增 agent 定义实体与两张绑定表，为既有的 `agent_skills` / `agent_mcp_servers` 补齐个人所有权与可见性字段，并给 `chat_conversations` 增加可空的 `agent_id`（对话绑定到哪个 agent）。

---

## 模块结构

```
src/shared/models/
├── agent.rs           ← 新增 agent_def / agent_skill_binding / agent_mcp_binding；扩展 agent_skill、agent_mcp_server
├── chat.rs            ← conversation 增 agent_id
└── mod.rs             ← 无改动（agent.rs 已登记）
src/migration/
├── m20260822_000001_agent_definitions.rs   ← 新迁移（建表/加列）
└── mod.rs             ← 登记新迁移
```

---

## 核心定义

```rust
// src/shared/models/agent.rs —— 新增三个模块（复用 base entity 宏）

/// agent 定义（用户自定义 agent 的资源资产载体）
pub mod agent_def {
    entity_base_with_tenant!("agent_defs", {
        owner_user_id: i64,      // 个人 owner（组织语义由 tenant_id 表达）；0 = 系统
        name: String,
        description: String,
        system_prompt: String,   // custom_system_prompt（指导主体段）
        model: String,           // provider/model
        max_turns: i32,          // budget：0=无限制
        max_cost_usd: f64,       // budget：0=无限制
        enabled: bool,
    });
}

/// agent ↔ skill 绑定
pub mod agent_skill_binding {
    entity_base_with_tenant!("agent_skill_bindings", {
        agent_id: i64,   // FK → agent_defs.id
        skill_id: i64,   // FK → agent_skills.id
    });
}

/// agent ↔ mcp server 绑定
pub mod agent_mcp_binding {
    entity_base_with_tenant!("agent_mcp_bindings", {
        agent_id: i64,         // FK → agent_defs.id
        mcp_server_id: i64,    // FK → agent_mcp_servers.id
    });
}
```

```rust
// 既有实体扩展（src/shared/models/agent.rs）
pub mod agent_skill {
    entity_base_with_tenant!("agent_skills", {
        // ...原有字段（name/description/base_dir/source/trust_level/version/author/enabled）
        owner_user_id: i64,    // 新增：个人 owner；0 = 平台
        visibility: String,    // 新增：枚举 snake_case 落库：private | tenant | global（mcp 无 global）
    });
}
pub mod agent_mcp_server {
    entity_base_with_tenant!("agent_mcp_servers", {
        // ...原有字段
        owner_user_id: i64,    // 新增：个人 owner；0 = 平台
        visibility: String,    // 新增：仅 private | tenant（mcp 不上市场，ADR-031）
    });
}
```

```rust
// src/shared/models/chat.rs —— conversation 绑定 agent
pub mod conversation {
    entity_base_with_tenant!("chat_conversations", {
        user_id: i64,
        title: String,
        model: String,
        system_prompt: Option<String>,
        // ...原有
        agent_id: Option<i64>,   // 新增：可空，绑定到 agent_defs.id（None = 未绑定，保持现状行为）
    });
}
```

```rust
// src/migration/m20260822_000001_agent_definitions.rs
pub struct Migration;
// prepare:
//   1. create_table agent_defs
//        - 继承 base 列（id/tenant_id/created_at/updated_at/deleted_at）
//        - owner_user_id: BigInteger（默认 0）
//        - name/description/system_prompt/model: String
//        - max_turns: Integer，max_cost_usd: Double
//        - enabled: Boolean
//        - 唯一索引 (tenant_id, owner_user_id, name)
//   2. create_table agent_skill_bindings     （agent_id/skill_id + 唯一 agent_id+skill_id）
//   3. create_table agent_mcp_bindings       （agent_id/mcp_server_id + 唯一 agent_id+mcp_server_id）
//   4. alter agent_skills  add owner_user_id BigInteger NOT NULL DEFAULT 0,
//                                 visibility String NOT NULL DEFAULT 'tenant'
//   5. alter agent_mcp_servers add owner_user_id BigInteger NOT NULL DEFAULT 0,
//                                      visibility String NOT NULL DEFAULT 'tenant'  -- mcp 默认租户空间可见
//   6. alter chat_conversations add agent_id BigInteger NULL
//        -- 不强制外键（存量 multi-tenant 混合数据），仅索引 agent_id
// 索引：agent_defs(tenant_id, owner), agent_skill_bindings(agent_id), agent_mcp_bindings(agent_id)
```

---

## 调用关系

```
migration (cli 触发)
   └─ m20260822_000001_agent_definitions
        ├─ create agent_defs / *_bindings
        ├─ alter agent_skills / agent_mcp_servers（加 owner/visibility）
        └─ alter chat_conversations（加 agent_id）
shared/models/agent.rs、chat.rs ← Entity 定义被 gateway 与 agent 层引用
```

---

## 设计要点

1. **agent_defs 不设 visibility**：ADR-031 的可见性语义只作用于 skill/mcp 这类"可被关联/市场"的资源；agent 自身是个人自用资产，保持私有即可，避免语义膨胀。
2. **owner_user_id 默认 0**：存量 `agent_skills` / `agent_mcp_servers` 行全部归"平台虚拟用户 0"，既有的租户共享语义不破坏（0 仍为平台级）；新数据由管理路径写入真实 user。
3. **mcp 默认 visibility='tenant'**：符合"mcp 仅租户空间可见"（ADR-031 §12.2），且与现状"按租户装配"兼容；skill 默认 'tenant' 亦与现状一致。**绝不新增 'global' 分支到 mcp**（不上市场红线）。
4. **chat_conversations.agent_id 可空 + 不加硬外键**：存量对话无 agent 绑定，加硬外键会让历史数据不可迁移；改为可空列 + 索引，运行时从 `agent_id.is_some()` 判定是否走 agent 装配。绑定表内改用外键（新表，无历史包袱）。
5. **跟随式更新落点**：运行时拷贝发生在每次 run（步骤 05），因此存储层只维护一份原本、不做版本副本——本步骤只建绑定关系，不复制任何 skill 内容。

---

## 验收

- `migration` 对空库可一次性跑通；`agent_skills`/`agent_mcp_servers` 已有存量行的场景：加列带 DEFAULT 不失败、旧行 owner=0/visibility='tenant' 正确落库。
- `cargo build` 编译通过；`cargo test` 中新增 entity 转换测试通过。
- `spec/database-contract.md` 登记 agent_defs / agent_skill_bindings / agent_mcp_bindings 三表及两表新增列。