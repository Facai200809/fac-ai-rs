# 步骤 4：Skill Gateway API handler 实现

> 文件：`src/gateway/handler/business/skill.rs`（新增）、`src/gateway/handler/business/mod.rs`、`src/shared/schema/skill.rs`
> 依赖：[步骤 1](./01-shared-infra.md)（SkillApiDTO / SkillFileUploadResponse + multipart feature）、[步骤 2](./02-skill-storage-migration.md)（skills/ 根目录）、[步骤 3](./03-remove-git-install.md)

---

## 目标

在 Gateway 层新增 Skill 管理 HTTP 接口：分页列表、单条详情、上传（multipart）、删除、启用、停用。
因上传为 multipart/form-data 且列表需合并 `tenant_id IN (auth.tenant_id, 0)`，全部采用自定义 handler（不走声明式 View 框架），通过 `Endpoint::new` 与原生 axum 路由挂载到 `skill` Namespace。

---

## 模块结构

```
src/gateway/handler/business/
├── skill.rs               ← 新增：Skill 管理 API（group + 6 个端点 + 辅助函数）
└── mod.rs                 ← 追加 pub mod skill;
src/shared/schema/
└── skill.rs               ← 引用步骤 1 的 SkillApiDTO / SkillFileUploadResponse
```

---

## 核心定义

### Namespace 路由组

```rust
//! Skill 管理 handler：技能的列表 / 详情 / 上传 / 删除 / 启停。

use std::path::PathBuf;

use axum::extract::Multipart;
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder};

use crate::gateway::handler::endpoint::{Endpoint, NoBody, NoQuery, Req};
use crate::gateway::handler::Namespace;
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::error::ApiError;
use crate::gateway::AppState;
use crate::shared::models::agent::agent_skill::{self, Entity as AgentSkillEntity};
use crate::shared::schema::skill::{SkillApiDTO, SkillFileUploadResponse};

/// 上传文件扩展名白名单
const ALLOWED_EXTENSIONS: &[&str] = &[
    "md", "json", "xls", "xlsx", "ppt", "pptx", "doc", "docx", "ts", "html",
];

/// Skill 资源路由组
pub fn group() -> Namespace<AppState> {
    Namespace::new("skill", "技能管理接口", "/skill")
        .endpoint(
            Endpoint::new("/list", "GET", "分页查询技能列表", list_skills)
                as Endpoint<AppState, NoBody, NoQuery, _ /* PaginatedResult<Vec<SkillApiDTO>> */, _>,
        )
        .endpoint(
            Endpoint::new("/{id}", "GET", "查询单条技能详情", get_skill_detail),
        )
        .endpoint(
            Endpoint::new("/{id}/enable", "PUT", "启用技能", enable_skill),
        )
        .endpoint(
            Endpoint::new("/{id}/disable", "PUT", "停用技能", disable_skill),
        )
        // upload（multipart）与 delete 绕过 Endpoint 泛型体系，见下文 raw 路由
}
```

> **注**：`/list` / `/{id}` / `enable` / `disable` 用 `Endpoint::new` 自定义 handler；
> `upload`（multipart）与 `delete`（删文件目录）需 `Multipart` / 文件系统副作用，通过 Namespace 的
> `raw_route`（步骤 6 框架微调，见设计要点 7）或独立 `utoipa::path` 文档存根挂载。

### list / detail handler 签名

```rust
/// 分页查询技能列表（合并 tenant_id IN (auth.tenant_id, 0)）
async fn list_skills(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<PaginatedResult<Vec<SkillApiDTO>>, ApiError> { ... }

/// 查询单条技能详情
async fn get_skill_detail(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<SkillApiDTO, ApiError> { ... }
```

### enable / disable handler 签名

```rust
/// 启用技能（更新 enabled = true）
async fn enable_skill(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<SkillApiDTO, ApiError> { ... }

/// 停用技能（更新 enabled = false）
async fn disable_skill(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<SkillApiDTO, ApiError> { ... }
```

### upload handler（multipart，原生 axum）

```rust
/// 上传技能（multipart/form-data）
///
/// 字段：files（多个文件，首个 SKILL.md 必须存在）+ 可选 description
async fn upload_skill(
    state: AppState,
    auth: AuthUser,          // 由 Extension<AuthUser> 注入
    mut multipart: Multipart,
) -> Result<SkillFileUploadResponse, ApiError> { ... }
```

### delete handler（软删 + 删文件目录）

```rust
/// 删除技能（软删 agent_skill + 删除 skills/{name}/ 目录）
async fn delete_skill(
    state: AppState,
    auth: AuthUser,
    skill_id: i64,           // 路径参数 {id}
) -> Result<SkillApiDTO, ApiError> { ... }
```

### frontmatter 解析（gateway 本地，不复用 agent 层）

```rust
/// 从 SKILL.md 内容解析 frontmatter（提取 name/description/version/author）
///
/// gateway 不 import agent 层（依赖方向红线），故在 handler 内提供简化解析；
/// 复用 serde_yml 反序列化 YAML frontmatter（`---` 分隔块）。
fn parse_frontmatter(content: &str) -> anyhow::Result<ParsedFrontmatter> { ... }

/// 解析后的 frontmatter 子集
struct ParsedFrontmatter {
    name: String,
    description: String,
    version: String,
    author: String,
}

/// skill name 合法性校验：1-64 字符、小写字母数字+连字符、不首尾/连续连字符
fn validate_skill_name(name: &str) -> Result<(), String> { ... }

/// 文件扩展名白名单校验
fn is_allowed_extension(filename: &str) -> bool { ... }
```

---

## 调用关系

```
HTTP /skill/upload (multipart/form-data)
  └─ upload_skill
       ├─ 逐字段消费 Multipart（files + description）
       ├─ is_allowed_extension → 拒绝白名单外扩展名
       ├─ 定位 SKILL.md → parse_frontmatter → ParsedFrontmatter
       ├─ validate_skill_name → 非法名 422
       ├─ 同名检查（tenant_id + name 未删除）→ 已存在 409
       ├─ 写文件到 {skills_dir}/{name}/（SKILL.md 放根，其余保持相对路径）
       └─ upsert agent_skill::Entity → SkillFileUploadResponse

HTTP /skill/list
  └─ list_skills
       ├─ req.auth() → tenant_id
       └─ AgentSkillEntity::find()
            .filter(TenantId.is_in([tenant_id, 0]))
            .filter(DeletedAt.is_null())
            → 分页 → Vec<SkillApiDTO>

HTTP /skill/{id}            → get_skill_detail → find_by_id + 软删过滤
HTTP /skill/{id}/enable     → enable_skill   → set enabled=true
HTTP /skill/{id}/disable    → disable_skill  → set enabled=false
HTTP /skill/{id} (DELETE)   → delete_skill   → 软删 Entity + 删 skills/{name}/ 目录
```

---

## 设计要点

1. **全部自定义 handler**：list 需合并平台级记录（`tenant_id IN (auth.tenant_id, 0)`），声明式 `List` View 仅做 `tenant_id = auth.tenant_id` 单值过滤，无法满足；upload 为 multipart，超出 View 框架的 `Body: DeserializeOwned` 约束。故 6 个端点统一自定义，保持 handler 风格一致。

2. **文件白名单**：`ALLOWED_EXTENSIONS` 在入口逐文件校验扩展名，白名单外文件直接拒绝（422）。白名单覆盖文档与脚本类型（md / json / office / ts / html），排除可执行与压缩包，降低沙箱写入风险。

3. **SKILL.md 必须存在**：上传的 `files` 中第一个名为 `SKILL.md` 的文件为入口；缺失则拒绝（422）。frontmatter 解析失败（无 `---` 块 / name 缺失）同样拒绝。

4. **frontmatter gateway 本地解析**：agent 层已有 `skill/parser.rs::parse_frontmatter`，但 gateway 不可 import agent 层（ARCHITECTURE §3.2 依赖方向红线）。handler 内提供简化版 `parse_frontmatter`，用 `serde_yml` 反序列化 `---` 分隔的 YAML 块，仅提取 name / description / version / author 四字段。

5. **skill name 合法性**：`validate_skill_name` 复用 agentskills.io 规范（1-64 字符、小写字母数字+连字符、不首尾/连续连字符），与目录名一致——文件夹名即为 skill name。

6. **同名检查 + 写入 upsert**：落盘前查 `agent_skill::Entity` 同 `tenant_id` + `name` 未删除记录，已存在返回 **409 Conflict**。写入时 SKILL.md 落 `{skills_dir}/{name}/` 根，其余文件按上传相对路径保持结构；写入后 upsert `agent_skill::Entity`（source = `tenant`、trust = `medium`）。

7. **upload / delete 的路由挂载**：`Multipart` 提取器无法经 `Endpoint` 泛型（`Body: DeserializeOwned`）注册。方案：Namespace 增加最小扩展 `raw_route(path, method, handler, doc_fn)`，将原生 axum handler 与 `utoipa::path` 文档存根一并登记（注册路由 + 合并 OpenAPI），对齐 `/chat` 端点的先例。delete 同理（需查 Model 后删文件目录，且响应 DTO）。

8. **删除策略**：软删 `agent_skill::Entity`（`deleted_at = now`）+ 删除 `skills/{name}/` 目录。软删保留 DB 审计追溯，物理删文件释放沙箱空间。删目录失败仅记 warn 不阻断 DB 软删（文件可后续清理）。

9. **enabled 切换不触碰文件**：enable/disable 仅更新 `agent_skill::Entity.enabled`，不读写文件系统；agent 加载时按 DB `enabled` 过滤 catalog。

10. **`skills_dir` 来自配置**：根目录 `skills/` 由配置项 `skills-dir`（步骤 1，默认 `"skills"`）注入，handler 从 `AppState` 读取，不硬编码路径。
