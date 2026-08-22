# 步骤 02：shared/schema DTO

> 文件：`src/shared/schema/agent.rs`（新）、`src/shared/schema/skill.rs`、`src/shared/schema/mcp.rs`、`src/shared/schema/mod.rs`
> 依赖：[步骤 01](./01-db-entities-migration.md)（列/实体稳定后可定 DTO）

---

## 目标

定义跨层共享的领域 DTO：`AgentMeta`（agent 定义）、`Visibility`（可见性枚举）、`AgentDef`（装配聚合）、绑定载荷；并给既有 `SkillMeta` / `McpServerMeta` 增加 `visibility`（+ 暴露 `owner_user_id` 供运行时拷贝保留出处）。

---

## 模块结构

```
src/shared/schema/
├── agent.rs    ← 新增：Visibility / AgentMeta / SkillBinding / McpBinding / AgentDef
├── skill.rs    ← SkillMeta 增 visibility
├── mcp.rs      ← McpServerMeta 增 visibility
└── mod.rs      ← 登记 pub mod agent;
```

---

## 核心定义

```rust
// src/shared/schema/agent.rs（新增）
/// 资源可见性（ADR-031 §12.2）；mcp 不适用 Global
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Private, // 仅自己可见
    Tenant,  // 租户空间内可见
    Global,  // 全局可见（市场）——仅 skill 可用，mcp 禁用
}
impl Visibility {
    pub fn to_db_str(&self) -> &'static str; // "private"|"tenant"|"global"
    pub fn from_db_str(s: &str) -> Option<Self>;
}

/// agent 定义（管理/装配共用的契约 DTO）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentMeta {
    pub id: i64,
    pub tenant_id: i64,
    pub owner_user_id: i64,
    pub name: String,
    pub description: String,
    pub system_prompt: String,
    pub model: String,
    pub max_turns: i32,
    pub max_cost_usd: f64,
    pub enabled: bool,
}

/// 绑定载荷（bind/unbind 请求体）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillBinding { pub agent_id: i64, pub skill_id: i64 }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpBinding  { pub agent_id: i64, pub mcp_server_id: i64 }

/// 装配聚合：运行时可用的 agent 能力面（步骤 04 resolve_def 产出）
#[derive(Debug, Clone)]
pub struct AgentDef {
    pub meta: AgentMeta,
    pub skills: Vec<crate::shared::schema::skill::SkillMeta>,
    pub mcps: Vec<crate::shared::schema::mcp::McpServerMeta>,
}
```

```rust
// src/shared/schema/skill.rs —— SkillMeta 增字段
pub struct SkillMeta {
    // ...原有
    pub owner_user_id: i64,
    pub visibility: Visibility,
}

// src/shared/schema/mcp.rs —— McpServerMeta 增字段
pub struct McpServerMeta {
    // ...原有
    pub owner_user_id: i64,
    pub visibility: Visibility, // 仅 Private/Tenant
}
```

---

## 调用关系

```
shared/schema/agent.rs
   ├─ 被 gateway/handler/business/agent.rs 引用（DTO 进出）
   └─ 被 agent/external/agentdef（resolve_def）引用（装配聚合）
shared/schema/skill.rs、mcp.rs
   └─ 被 skill/mcp store 与 agentdef 引用（visibility/owner）
```

---

## 设计要点

1. **DTO 与 DB 列类型对齐**（复用铁律）：`Visibility` 在 shared 层用 Rust 枚举、落库用 snake_case 字符串（对齐 `SkillTrustLevel` 的 `to_db_str` 先例），不引入新序列化库。
2. **`AgentDef` 放 shared/schema**：它是 agent 层装配的聚合输出，但也是未来 gateway 查询 / worker 需要的领域类型，放共享层避免在应用层造平行结构（教训: 不要重造 Message）。
3. **`Visibility::Global` 单列**：mcp 侧仍共用 `Visibility` 类型，用上边界"mcp 不允许 Global"在 store 层/装配层强校验（步骤 03/04），而非给 mcp 单独造一个枚举——避免类型膨胀，语义由约束表达。
4. **meta 暴露 `owner_user_id`**：步骤 05 运行时拷贝需在沙箱内记录"来自哪个 owner 的原本"，供审计留痕；故元数据必须携带 owner，而非只在绑定表藏 id。