# FacAI 架构与模块边界规则

> 本文件是全体 vibe coding（人机协作开发）的硬性约束。
> 新增 / 修改代码前必须先对照本文件，确认模块归属与依赖方向。
> **违反任何一条「禁止」规则的改动不得合入。**

---

## 1. 分层总览

项目自上而下分为三层，依赖只能从上层指向下层，**严禁反向**。

```
┌─────────────────────────────────────────────┐
│  入口层    main.rs / cli/                    │
├─────────────────────────────────────────────┤
│  应用层    agent/   gateway/   worker/       │
│            migration/                        │
├─────────────────────────────────────────────┤
│  共享层    shared/                           │
│            ├─ config/   schema/   logger/    │  ← 叶子（零跨模块依赖）
│            ├─ auth/     policy/              │  ← 叶子（零跨模块依赖）
│            ├─ models/                        │  ← 自包含（仅内部 base）
│            ├─ db/                            │  ← 依赖 config + schema
│            ├─ mcp/                           │  ← 依赖 schema
│            └─ redis/                         │  ← 依赖 config
└─────────────────────────────────────────────┘
```

判定口诀：**`use crate::` 的路径只能往「下」走，不能往「上」回。**
- 共享层永远是被依赖方，应用层/入口层永远是依赖方。
- 应用层模块之间不直接 import 彼此的业务代码。

---

## 2. 模块职责边界

### 入口层

| 模块 | 职责 | 允许依赖 |
|------|------|----------|
| `main.rs` | 进程入口，加载并校验配置、初始化日志与雪花 ID，调用 `cli::run` | `cli`, `shared`（config / logger / models） |
| `cli/` | clap 命令解析与子命令分发 | `agent`, `gateway`, `worker`, `migration`, `mcp_server`, `shared` |

### 应用层

| 模块 | 职责 | 允许依赖 |
|------|------|----------|
| `agent/` | Agent 核心运行时：master loop 状态机、Tool trait + Registry、LLM Provider 适配、Session 管理、**事务性 checkpoint 持久化（唯一写入口）、run 挂起/恢复状态机（HITL）** | `shared` |
| `gateway/` | HTTP 网关：axum 路由、JWT 中间件、Swagger、声明式路由框架、业务 handler 直连 DB | `shared` |
| `mcp_server/` | MCP Doc Resource Server：读取 openapi.yaml 提供 gateway 接口 / schema 查询工具（Streamable HTTP，零 DB 依赖，ADR-029） | `shared`（config） |
| `worker/` | PG 队列消费：轮询 `agent_run_jobs` 表，claim pending job → 调用 agent 执行 LoopEngine → 标记 job 完成/失败 | `shared`, `agent`(仅接口) |
| `migration/` | 数据库迁移：基于 sea-orm-migration 的版本化建表/改表，由 cli 触发执行 | 无内部依赖（仅 sea-orm-migration 外部 crate） |

### 共享层（`shared/`）

| 子模块 | 职责 | 定位 |
|--------|------|------|
| `config/` | 配置结构定义 + TOML 加载 + `validate` | **叶子**，不依赖 shared 内任何其他模块 |
| `schema/` | 纯数据结构（DTO / 分页 `common.rs` / 请求响应体），无 IO | **叶子** |
| `logger/` | 日志初始化 | **叶子** |
| `auth/` | 密码哈希工具（argon2），无 IO | **叶子** |
| `policy/` | 策略清单（白名单 / 黑名单）唯一事实源（ADR-043），零跨模块依赖 | **叶子** |
| `models/` | sea-orm Entity 定义（`base.rs` 提供宏，`agent`/`chat`/`memory`/`system` 复用） | 自包含，仅模块内 `base` 依赖 |
| `db/` | 数据库连接池 + 泛型 CRUD（`connector`/`operator`/`reader`）+ **事务辅助（checkpoint 单事务提交）** | 依赖 `config`（连接参数）与 `schema::common`（分页结构） |
| `mcp/` | MCP 客户端 + 多传输（SSE / Streamable HTTP）+ 连接探测（ADR-009 / ADR-042） | 依赖 `schema::mcp`（非叶子） |
| `redis/` | Redis 连接池管理（deadpool-redis） | 依赖 `config`（连接参数） |

---

## 3. 依赖规则

### 3.1 允许的依赖方向（白名单）

依据当前代码中实际的 `use crate::` 关系整理，仅以下方向合法：

> **本清单是唯一事实源**：`coding-rule.md` §1 只写禁止项，不再重复维护允许方向（2026-09-28 收敛，此前两处各写一份已漂移出 `gateway → agent` 被误允许、漏 `migration`/`redis`/`mcp` 等问题）。

```
main.rs            → cli, shared(config / logger)
cli                → agent, gateway, worker, migration, mcp_server, shared
agent              → shared
gateway            → shared
mcp_server         → shared(config)
worker             → shared, agent(仅接口)
migration          → （无内部依赖，仅 sea-orm-migration）

shared::db         → shared::config, shared::schema
shared::models     → shared::models::base（仅内部）
shared::redis      → shared::config
shared::mcp        → shared::schema::mcp（+ 外部运行时 crates：rmcp/eventsource-stream/reqwest）
shared::config     → （无）
shared::schema     → （无）
shared::logger     → （无）
shared::auth       → （无）
shared::policy     → （无）
```

### 3.2 禁止的反向 / 跨层依赖（红线）

以下 `use` 一律禁止，CI / review 必须拦截：

1. **共享层不得依赖应用层或入口层**
   - `shared::*` 中出现 `use crate::agent` / `crate::gateway` / `crate::worker` / `crate::cli` → 禁止。
2. **叶子模块不得依赖同层其他模块**
   - `config` / `schema` / `logger` / `auth` / `policy` 之间不得互相 `use crate::shared::xxx`。
   - 例如 `config` 不许 `use crate::shared::schema::*`。（`redis` 非叶子，允许依赖 `config`。）
3. **models 不得依赖 db**
   - Entity 定义（`models/`）只描述结构，不含查询逻辑；`use crate::shared::db::*` 在 `models/` 中 → 禁止。
   - 查询逻辑统一放 `db/`，由调用方组合 entity + db 工具。
4. **db 不得依赖 models**
   - `db/` 当前是泛型 CRUD（`reader`/`operator` 用泛型 `E: EntityTrait`），不绑定具体 entity。
   - 若确需在 db 层引用某 entity，必须走泛型参数，而非 `use crate::shared::models::*`。
5. **应用层模块之间不得直接 import 业务实现**
   - `agent` 不得 `use crate::gateway`；当前 `gateway` / `worker` 均不依赖 `agent`，各自独立工作。
   - 未来若 `gateway` / `worker` 需要与 `agent` 协作，必须经显式 channel / trait 抽象，不得深入其内部函数；跨应用层协作一律经 `shared` 中转。

### 3.3 自检命令

提交前可用以下命令快速自检依赖方向是否越界：

```bash
# 共享层是否反向依赖了应用层/入口层（应无输出）
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/

# 叶子模块是否互相依赖（应无输出）
grep -rn -E "use crate::shared::(config|schema|logger|auth|policy)::" src/shared/config/ src/shared/schema/ src/shared/logger/ src/shared/auth/ src/shared/policy/

# models 是否依赖 db（应无输出）
grep -rn "use crate::shared::db" src/shared/models/

# db 是否依赖具体 models（应无输出）
grep -rn "use crate::shared::models" src/shared/db/

# 导出的策略清单无本地重复副本（除 policy 定义处外应无输出）：
#   产物扩展名白名单：仅 shared/policy/artifact.rs 一处
grep -rn "ALLOWED_ARTIFACT_EXTENSIONS\|is_allowed_display_artifact_extension" src/ --include=*.rs | grep -v "src/shared/policy/artifact.rs" || true
#   Python 禁模块黑名单：仅 shared/policy/python.rs
grep -rn "forbidden_imports\|forbidden_patterns" src/ --include=*.rs | grep -v "src/shared/policy/python.rs" || true
#   技能上传扩展名 & 命令路由：仅 shared/policy/{skill_import,skill_script}.rs
grep -rn "SKILL_IMPORT_EXTENSIONS\|EXTENSION_ROUTE" src/ --include=*.rs | grep -v "src/shared/policy/" || true
```

---

## 4. 代码层实操约定

### 4.1 import 规范
- 跨模块一律用绝对路径：`use crate::shared::config::loader::AppConfig;`，禁止 `use super::super::...` 的相对跳跃。
- 模块内部（如 `models::chat` 引 `models::base`）可用 `use crate::shared::models::base::*` 或 `super::base`。

### 4.2 模块对外只暴露必要项
- 每个模块的 `mod.rs` 决定对外可见面；内部实现细节不 `pub`。
- 新增子模块必须在对应 `mod.rs` 中 `pub mod xxx;` 登记，未登记的 `.rs` 不得被引用。

### 4.3 配置加载约定
- 配置由入口处加载一次并校验：`AppConfig::from_file(...)?` 后立即 `cfg.validate()`。
- `validate()` 内部对非法配置直接 `exit(1)`，调用方无需再判空。
- 业务模块只接收已校验的 `&AppConfig`（或其子结构），不得自行重新读文件。

---

## 5. 变更本规则

修改本文件须经全体协作方确认。新增模块时必须同步补全：模块归属层、职责、允许依赖、对应禁止项与自检命令。

### 变更记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-09 | 登记 shared/policy 叶子模块（ADR-043）：策略清单（白名单/黑名单）集中托管，§2 表格 / §3.1 白名单 / §3.3 自检命令同步补充 |
| 2026-08-16 | 登记 mcp_server 模块（ADR-029）：应用层表新增行、cli 允许依赖补充、§3.1 白名单新增 `cli → mcp_server` 与 `mcp_server → shared(config)` |
