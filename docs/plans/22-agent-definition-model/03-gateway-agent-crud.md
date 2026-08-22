# 步骤 03：Gateway 管理 CRUD（agent 定义 + 绑定 + 可见性）

> 文件：`src/gateway/handler/business/agent.rs`（新）、`src/gateway/handler/business/skill.rs`、`src/gateway/handler/business/mcp.rs`、`src/gateway/router.rs`、`src/gateway/mod.rs`
> 依赖：[步骤 01](./01-db-entities-migration.md)、[步骤 02](./02-shared-schema-dto.md)
> 同步契约：`spec/api-contract.md`（新增 agent 端点）；`spec/auth-contract.md`（owner/租户隔离）

---

## 目标

管理面（gateway）提供 agent 定义 CRUD、绑定/解绑 skill、mcp，以及 skill/mcp 的可见性管理。数据访问沿 `skill.rs` / `mcp.rs` 先例（`shared/db` 泛型 + `shared/models`），**不 import 应用层**。

---

## 模块结构

```
src/gateway/handler/business/
├── agent.rs    ← 新增 handler：agent_defs CRUD + bind/unbind skill & mcp + 装配读取
├── skill.rs    ← 扩展：列表/更新带 visibility & owner 过滤；build 入市需要 register
├── mcp.rs      ← 扩展：列表/更新带 visibility & owner
└── (mod 登记)
src/gateway/router.rs   ← 挂 agent 端点组（CRUD / bind / unbind / get-def）
```

---

## 核心定义

```rust
// src/gateway/handler/business/agent.rs
// JWT 中间件已注入 tenant_id / user_id（handler 从 RequestState 取）

// ── agent 定义 CRUD ──
pub async fn list(cs: &ctx::App, req: &Request) -> Result<Response>;      // GET  /api/agent?tenant=..&owner=..
pub async fn create(cs: &ctx::App, req: &Request) -> Result<Response>;    // POST /api/agent   body: {name,description,system_prompt,model,max_turns,max_cost_usd}
pub async fn update(cs: &ctx::App, req: &Request) -> Result<Response>;    // PUT  /api/agent/{id}
pub async fn delete(cs: &ctx::App, req: &Request) -> Result<Response>;    // DEL  /api/agent/{id}（软删）
pub async fn get(cs: &ctx::App, req: &Request) -> Result<Response>;       // GET  /api/agent/{id}  → AgentMeta

// ── 绑定管理 ──
pub async fn bind_skill(cs: &ctx::App, req: &Request) -> Result<Response>;   // PUT /api/agent/{id}/skill/{skill_id}
pub async fn unbind_skill(cs: &ctx::App, req: &Request) -> Result<Response>; // DEL /api/agent/{id}/skill/{skill_id}
pub async fn bind_mcp(cs: &ctx::App, req: &Request) -> Result<Response>;     // PUT /api/agent/{id}/mcp/{server_id}
pub async fn unbind_mcp(cs: &ctx::App, req: &Request) -> Result<Response>;   // DEL /api/agent/{id}/mcp/{server_id}
pub async fn get_def(cs: &ctx::App, req: &Request) -> Result<Response>;      // GET /api/agent/{id}/def → AgentDef（运行时装配读取的只读视图）

// ── 可见性管理（skill.rs / mcp.rs 内）──
// PATCH /api/skill/{id}/visibility  body:{visible:"private"|"tenant"|"global"}
// PATCH /api/mcp/{id}/visibility    body:{visible:"private"|"tenant"}  // 拒绝 global → 422
```

```rust
// 内部数据访问（复用 shared/db 泛型；关键校验前置）
async fn ensure_agent_belongs(db, agent_id, tenant_id, user_id) -> anyhow::Result<AgentDefEntity> { ... }
    // - agent_defs 需满足：tenant_id = ctx.tenant 且 owner_user_id = ctx.user（或 owner=0 平台）
// bind 前校验被绑资源"有入口"（ADR-031 §12.2）：
//   skill：visibility!=Private || owner==ctx.user（Global/Tenant/自有 Private 都可绑）
//   mcp  ：仅 tenant 空间（tenant_id==ctx.tenant）且 visibility!=Global（强拒 Global→422）
```

---

## 调用关系

```
gateway/handler/business/agent.rs
   ├─ shared/db::{operator,reader}（泛型 CRUD）
   ├─ shared/models/agent::{agent_def, agent_skill_binding, agent_mcp_binding}
   └─ shared/schema/agent::{AgentMeta, Visibility, ...}
router.rs → 挂路由（JWT 中间件前置鉴权；owner/租户隔离在 handler 内校验）
```

---

## 设计要点

1. **owner/租户隔离在 handler 内显式校验**（对齐 mcp.rs 先例）：所有 agent 操作 `tenant_id = ctx.tenant`；owner 维度 `owner_user_id = ctx.user || 0`。避免网关开放越权入口。
2. **绑定入口 = 可见性判定句**：ADR-031 "可见性决定有无入口"。skill 允许"自有 Private / Tenant / Global"（跨租户市场可绑）；mcp 强拒 `Global`（`422`），并限定 `tenant_id==ctx.tenant`（仅本租户可绑）——这是 mcp 不上市场的硬约束落地处。
3. **不触碰 LoopEngine 运行时**：本步骤是纯管理路径（CRUD/绑定），不经 checkpoint（coding-rule §10.1），用 shared/db 泛型即可，不 import agent 层。
4. **`get_def` 提供只读装配视图**：gateway 复用了 `AgentDef` DTO，但**只读**；运行时的真正装配 query 放在 agent 层（步骤 04），gateway 不走 agent::external，避免 `gateway → agent` 反向依赖。

---

## 验收

- 空库创建 agent、bind/unbind skill/mcp、改可见性均返回预期码；skill/mcp 绑定走可见性门槛。
- 越权（他人 tenant / 非本人 owner 的 Private 资源 / mcp global）被 401/403/422 拒绝。
- `spec/api-contract.md` 登记全部新端点 + 错误码；`spec/auth-contract.md` 记录 owner/租户隔离表述。