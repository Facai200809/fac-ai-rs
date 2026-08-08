# 步骤 7：agent_skills 表 + 租户级供给

> 文件：`src/migration/m20260807_000003_agent_skills.rs`、`src/shared/models/agent.rs`、`src/agent/external/skill/store.rs`、`src/agent/external/skill/loader.rs`
> 依赖：[步骤 2](./02-frontmatter-parser.md)（可并行于 03~06）
> 修订：2026-08-07（mas-review）——高层 store 落位由 `shared/db/skill_store.rs` 改为 `agent/external/skill/store.rs`（见设计要点 7）

---

## 目标

新增 `agent_skills` 元数据表（多租户技能管理），提供 agent 层高层读写函数，扩展 loader 支持租户技能目录——实现设计文档决策 2 的"租户/用户级供给"。

---

## 模块结构

```
src/migration/
└── m20260807_000003_agent_skills.rs   ← 新增建表迁移（mod.rs 登记）

src/shared/
└── models/agent.rs                    ← 新增 AgentSkill Entity（entity_base_with_tenant!）

src/agent/external/skill/
├── store.rs                           ← 新增：高层 CRUD（管理路径读写，含 sea-orm 细节）
├── loader.rs                          ← 扩展：租户目录扫描
└── ...
```

---

## 核心定义

### 迁移：agent_skills 表

```rust
//! 增量迁移：`agent_skills` 建表（多租户技能元数据）。

/// 字段（entity_base_with_tenant 四固定字段 + 业务字段）：
/// - id: i64 PK（雪花）
/// - tenant_id: i64（租户隔离；内置技能行 tenant_id = 0 表示平台级）
/// - name: VARCHAR(64)（技能名，唯一约束：tenant_id + name + deleted_at）
/// - description: TEXT
/// - base_dir: VARCHAR(512)（资源根目录绝对路径）
/// - source: VARCHAR(16)（builtin / tenant / remote）
/// - trust_level: VARCHAR(16)（high / medium / low）
/// - version: VARCHAR(32)（默认 "0.0.0"）
/// - author: VARCHAR(128)（默认 "unknown"）
/// - enabled: BOOLEAN（默认 true）
/// - created_at / updated_at / deleted_at: BIGINT
///
/// 索引：idx_agent_skills_tenant（tenant_id + enabled）
```

### shared/models/agent.rs（Entity）

```rust
/// agent_skills 表 Entity（多租户技能元数据）
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize)]
#[sea_orm(table_name = "agent_skills")]
pub struct Model {
    // entity_base_with_tenant! 宏展开：id / tenant_id / created_at / updated_at / deleted_at
    pub name: String,
    pub description: String,
    pub base_dir: String,
    pub source: String,
    pub trust_level: String,
    pub version: String,
    pub author: String,
    pub enabled: bool,
}
// 使用 entity_base_with_tenant!("agent_skills", { ... }) 宏生成（coding-rule §4）
```

### agent/external/skill/store.rs（高层函数，管理路径专用）

```rust
//! agent_skills 表高层读写——管理路径专用（CLI / 上传），
//! 不属于 LoopEngine 运行时主路径（不经过 checkpoint）。
//!
//! 落位说明（mas-review 结论）：绑定具体 Entity 的高层 store 放应用层
//! （对齐 ConversationContext 先例），shared/db 保持纯泛型 CRUD 不破红线
//! （ARCHITECTURE.md §3.2-4 / coding-rule §1）。

use crate::shared::models::agent::AgentSkill as AgentSkillModel;
use crate::shared::schema::skill::{SkillMeta, SkillSource, SkillTrustLevel};

/// 租户技能元数据 → SkillMeta（base_dir 拼 location = base_dir/SKILL.md）
pub fn meta_to_skill(m: &AgentSkillModel, tenant_id: i64) -> SkillMeta { { ... } }

/// 按租户列出技能元数据（enabled 过滤可选；软删除过滤内置）
pub async fn list_skills(db: &DatabaseConnection, tenant_id: i64, only_enabled: bool) -> anyhow::Result<Vec<SkillMeta>>;

/// 注册/更新租户技能（name + tenant 幂等：存在则更新元数据）
pub async fn upsert_skill(db: &DatabaseConnection, tenant_id: i64, meta: &SkillMeta) -> anyhow::Result<()>;

/// 软删除技能（enable=false 用 update；删除走 SoftDeletableEntity 约定）
pub async fn delete_skill(db: &DatabaseConnection, tenant_id: i64, name: &str) -> anyhow::Result<()>;

/// 启用/停用技能
pub async fn set_skill_enabled(db: &DatabaseConnection, tenant_id: i64, name: &str, enabled: bool) -> anyhow::Result<()>;

/// 加载租户技能元数据（合并内置扫描结果 + DB 租户记录）
pub async fn load_tenant_skills(
    db: &DatabaseConnection,
    tenant_id: i64,
    skills_root: &std::path::Path,
) -> anyhow::Result<Vec<SkillMeta>> { { ... } }
```

### loader.rs 扩展

```rust
/// 扫描租户技能目录：{skills_root}/tenant-{tenant_id}/（source=Tenant, trust=Medium）
/// 与内置扫描同规则（深度 1、SKILL.md 判定、宽松校验）
pub async fn scan_tenant_dir(root: &std::path::Path, tenant_id: i64) -> Vec<ParsedSkill>;

/// 汇总入口：内置 + 租户目录 + DB 元数据（enable 状态以 DB 为准）合并去重
///
/// 同名冲突优先级（低 → 高）：内置 < 租户目录 < DB 记录（warn 记录 shadow）
pub async fn load_all_skills(
    db: Option<&DatabaseConnection>,
    tenant_id: i64,
    skills_root: &std::path::Path,
) -> anyhow::Result<Vec<SkillMeta>>;
```

---

## 调用关系

```
CLI 上传/安装（步骤 8）
    ▼
agent::external::skill::store::upsert_skill（写元数据 DB + 资源落沙箱目录）
    ▼
agent::run_loop → load_all_skills（内置目录 + 租户目录 + DB）
    ▼
build_manager → catalog（enable 过滤，DB 为准）
```

---

## 设计要点

1. **`tenant_id = 0` 表示平台级（内置）**：内置技能也走同一张表登记（部署初始化时 upsert），catalog 构建统一从 `load_all_skills` 出——避免"内置走文件、租户走 DB"两套真相源。
2. **`name` 唯一约束 `(tenant_id, name, deleted_at)`**：软删除兼容——`deleted_at` 参与唯一键避免删除后无法重建同名技能。
3. **source/trust_level 存字符串**：DB 层不依赖 schema 枚举类型（sea-orm 字符串列 + 转换函数），枚举解析在边界完成——与项目 `status` 字段既有模式一致。
4. **管理路径与运行时主路径分离**：`skill_store` 是管理写入口（CLI/gateway 上传），LoopEngine 运行时不写技能表（激活不产生 DB 写）——不触碰 coding-rule §10.1 的 checkpoint 唯一写入口红线。
5. **启用状态以 DB 为准**：文件系统只有文件（存在/缺失），enable/disable 是管理状态，存 DB；目录扫描的 ParsedSkill 与 DB 记录合并时以 DB `enabled` 为准。
6. **契约同步**：新表 + 新迁移登记 `spec/database-contract.md` / `spec/migration-contract.md`（selfcheck 自动修补确定性清单；行为描述由 `/mas-contract` 处理）。
7. **store 落位 agent 层（mas-review 阻断项修复，2026-08-07 修订）**：初始设计将高层函数放 `shared/db/skill_store.rs`，违反 ARCHITECTURE.md §3.2-4 与 coding-rule §1 红线（`shared/db` 不得 import `shared::models`，selfcheck 会拦截）。经用户确认：绑定具体 Entity 的高层 store 统一放应用层 `agent/external/skill/store.rs`（对齐 `ConversationContext` 先例，与 plan 09 MCP 的 `agent/external/mcp/store.rs` 落位一致），`shared/db` 保持纯泛型 CRUD。

---

## 验收

- [ ] `cargo run migration` 执行成功（agent_skills 建表）
- [ ] `cargo test`：upsert/list/delete/set_enabled 用例（`test/unit/agent_store.rs` 或新建 `test/unit/skill_store.rs`）
- [ ] `cargo test skill`：`load_all_skills` 合并优先级（内置 < 租户目录 < DB）用例
