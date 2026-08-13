# 步骤 6：路由注册 + 契约同步 + 编译验证

> 文件：`src/gateway/router.rs`、`src/gateway/handler/business/mod.rs`、`spec/api-contract.md`
> 依赖：[步骤 4](./04-skill-gateway-api.md)、[步骤 5](./05-mcp-gateway-api.md)

---

## 目标

将 skill / mcp 两个 Namespace 注册到 gateway 主 Router，同步 API 行为契约文档，并通过编译 / 测试 / OpenAPI 生成全链路验证。

---

## 模块结构

```
src/gateway/
├── router.rs                         ← namespaces() 追加 skill::group() + mcp::group()
└── handler/business/
    └── mod.rs                        ← 确认 pub mod skill; + pub mod mcp;
spec/
├── api-contract.md                   ← §5 新增 skill / mcp 端点描述
├── database-contract.md              ← 无变化（表结构不变）
└── migration-contract.md             ← 无变化（无新 migration）
```

---

## 核心定义

### router.rs — namespaces() 追加注册

```rust
// src/gateway/router.rs

// use 声明追加 skill / mcp
use crate::gateway::handler::business::{
    auth, chat, conversation, group, log, memory, message,
    skill, mcp, tenant, user,
};

/// 所有资源路由组
pub fn namespaces() -> Vec<Namespace<AppState>> {
    vec![
        auth::group(),
        message::group(),
        conversation::group(),
        tenant::group(),
        user::group(),
        group::group(),
        log::access(),
        log::agent(),
        memory::group(),
        skill::group(),   // 新增：技能管理
        mcp::group(),     // 新增：MCP server 管理
    ]
}
```

### business/mod.rs — 模块登记

```rust
// src/gateway/handler/business/mod.rs

pub mod auth;
pub mod chat;
pub mod conversation;
pub mod group;
pub mod log;
pub mod mcp;       // 新增
pub mod memory;
pub mod message;
pub mod skill;     // 新增
pub mod tenant;
pub mod user;
```

### spec/api-contract.md — §5 新增端点契约

在「当前已注册端点」中追加两个小节：

#### 技能管理（`/skill`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/skill/list` | 需要 | 分页查询技能列表（合并 tenant_id=0 平台级） |
| GET | `/skill/{id}` | 需要 | 查询单条技能详情 |
| POST | `/skill/upload` | 需要 | 上传技能（multipart/form-data） |
| DELETE | `/skill/{id}` | 需要 | 删除技能（软删 + 删文件目录） |
| PUT | `/skill/{id}/enable` | 需要 | 启用技能 |
| PUT | `/skill/{id}/disable` | 需要 | 停用技能 |

#### MCP server 管理（`/mcp`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/mcp/list` | 需要 | 分页查询 MCP server 列表（合并 tenant_id=0） |
| GET | `/mcp/{id}` | 需要 | 查询单条 MCP server 详情 |
| POST | `/mcp/create` | 需要 | 注册 MCP server（连接测试 + 加密落库） |
| DELETE | `/mcp/{id}` | 需要 | 删除 MCP server（软删） |
| PUT | `/mcp/{id}/enable` | 需要 | 启用 MCP server |
| PUT | `/mcp/{id}/disable` | 需要 | 停用 MCP server |
| GET | `/mcp/{id}/inspect` | 需要 | 重新握手并返回工具清单 |

> **注册保证**：`namespaces()` **MUST** 在 gateway 启动时包含 `skill::group()` 与 `mcp::group()`；
> list / detail **MUST** 合并 `tenant_id IN (auth.tenant_id, 0)` + 过滤 `deleted_at IS NULL`；
> upload **MUST** 校验文件扩展名白名单 + SKILL.md frontmatter；
> create **MUST** 连接测试通过后再加密落库，密钥明文 **MUST NOT** 入库或入日志。

---

## 调用关系

```
build_router(state)
  ├─ namespaces()
  │    ├─ ...（既有 9 个 Namespace）
  │    ├─ skill::group()  → Namespace("skill", "/skill")
  │    │     ├─ /skill/list  /skill/{id}  /skill/upload
  │    │     └─ /skill/{id}/enable  /disable  /skill/{id}(DELETE)
  │    └─ mcp::group()    → Namespace("mcp", "/mcp")
  │        ├─ /mcp/list  /mcp/{id}  /mcp/create  /mcp/{id}(DELETE)
  │        └─ /mcp/{id}/enable  /disable  /mcp/{id}/inspect
  ├─ build_openapi(namespaces)  → 合并 spec → SwaggerUi
  └─ 中间件链（jwt_auth → role_auth）

fac gen-doc
  └─ 复用 namespaces() → 生成离线 OpenAPI（含 skill / mcp 端点）
```

---

## 设计要点

1. **单点注册**：`namespaces()` 是路由与 OpenAPI 文档的唯一真相源（`build_router` 与 CLI `gen-doc` 共用）。追加 `skill::group()` / `mcp::group()` 即同时完成路由挂载与文档生成，无需多处同步。

2. **契约仅动 api-contract.md**：本次新增端点不涉及表结构变更（`agent_skills` / `agent_mcp_servers` 表已存在），故 `database-contract.md` 与 `migration-contract.md` 无变化。skill 存储迁移（步骤 2）已在前序步骤落地。

3. **list 端点偏离标准 View 契约的说明**：`/skill/list` 与 `/mcp/list` 合并 `tenant_id IN (auth.tenant_id, 0)`（平台级 + 租户级），与 api-contract §4 标准 `List` View 的 `tenant_id = auth.tenant_id` 单值过滤不同。契约 §5 显式标注「合并 tenant_id=0」，避免与 §4 保证冲突。

4. **upload 为非标准端点**：`POST /skill/upload` 接收 `multipart/form-data`，请求体非 JSON，api-contract §1 反序列化保证（JSON / form-urlencoded）不覆盖 multipart。契约中显式标注请求格式，Swagger UI 通过 `utoipa::path` 文档存根（content_type = multipart/form-data）呈现。

5. **验证闭环**：四步验证覆盖编译（`cargo build`）、回归（`cargo test`）、文档（`fac gen-doc` 确认端点出现）、运行时（Swagger UI 手动验证）。任一步失败即阻断交付。

---

## 验证步骤

1. **编译**：

   ```bash
   cargo build
   ```

   确认 skill.rs / mcp.rs / router.rs / mod.rs 编译通过，无依赖方向违规（gateway 不 import agent 层）。

2. **测试**：

   ```bash
   cargo test --lib
   ```

   确认全量单元测试通过（既有用例 + 步骤 1 / 4 / 5 新增 DTO 解析 / 白名单 / frontmatter / name 校验用例）。

3. **自检**：

   ```bash
   bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast
   ```

   确认依赖方向 / 测试归口 / 契约同步检查无 FAIL（本步骤已同步 api-contract.md，契约同步 WARN 应清零）。

4. **OpenAPI 文档生成**：

   ```bash
   fac gen-doc
   ```

   确认生成的 OpenAPI spec 中出现 `/skill/*` 与 `/mcp/*` 端点（paths + components schemas 含 SkillApiDTO / McpApiDTO / CreateMcpRequest 等）。

5. **运行时 Swagger UI 验证**：

   启动 gateway → 打开 `/swagger-ui` → 确认 `skill` / `mcp` 两个 tag 出现，端点列表完整，手动触发 `/skill/list` 与 `/mcp/list`（携带有效 JWT）返回分页数据。
