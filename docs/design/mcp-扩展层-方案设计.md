# MAS-Rust MCP 扩展层方案设计

> 本文档基于 2026-08 对 MCP（Model Context Protocol）规范、官方 Rust SDK（rmcp）与项目现状的调研，给出 MAS-Rust 的 MCP 扩展层设计方案。
>
> **文档性质**：方案设计（调研 + 设计决策）。设计确认后，由 `/mas-decision` 建档为 ADR，由 `/mas-plan` 拆分为实现计划。

---

## 〇、定位澄清：MCP 是什么、不是什么

**MCP（Model Context Protocol）= 远程工具接入协议**：让 agent 以标准方式发现并调用外部服务暴露的工具（tools）、资源（resources）、提示词（prompts）。本设计只消费 **tools** 能力——把远程工具注册为本地 `Tool`。

与项目既有概念的边界：

| 概念 | 回答的问题 | 形态 | 与 MCP 的关系 |
|------|-----------|------|--------------|
| **Tool**（内置） | 能执行什么动作 | 函数式接口（name + schema + call） | MCP 工具经适配器实现同一 trait，注册进同一注册表 |
| **Skill** | 这类任务怎么做 | 指令 + 脚本 + 资源包 | 正交；Skill 教模型"何时、如何组合 MCP 工具" |
| **A2A** | 外部 agent 如何协作 | 远程 agent 注册 | 正交；A2A 是 agent 间协作，MCP 是工具接入 |
| **MCP** | 远程能力如何接入 | 远程工具注册 | —— |

**MAS-Rust 定位回顾**（master-loop 决策）：云端沙箱内的通用任务智能体平台。MCP 是平台向生态开放的通道——租户注册自己的服务（数据库、内部 API、专有工具）即可被 agent 调用，无需平台侧定制开发。

---

## 一、调研结论：MCP 协议与 Rust 生态现状

### 1.1 协议演进

- **2024-11**：Anthropic 发布 MCP v1.0 草案，业界快速跟进（Claude Code、Cursor、VS Code、IDE 生态）
- **2025-03-26**：规范合并传输层——**Streamable HTTP** 取代原 HTTP+SSE 双端点方案，成为唯一远程传输；stdio 保留给本地子进程
- **2025-06-18**：稳定版发布（2025-06-18 spec 快照），当前主流客户端实现基线
- **2026-07-28**：发布候选版（Release Candidate）推出"无状态核心"——弱化 session 握手、支持无状态请求、缓存机制、授权收紧。**尚未转正**，为观察项（见 §6）

### 1.2 传输层：Streamable HTTP（2025-06-18 稳定版）

| 特性 | 内容 |
|------|------|
| 端点 | 单一 HTTP URL，JSON-RPC 2.0 载荷 |
| 请求 | `POST` JSON-RPC 消息；可选 `GET` 建立 SSE 服务端推送流（listen） |
| 响应 | 单条 JSON 或 SSE 流（分块返回多事件，如 `tools/call` 流式结果） |
| 会话 | 服务端可选有状态——通过 `Mcp-Session-Id` header 传递；无状态服务端无需会话 |
| 握手 | 客户端 `initialize`（声明 protocolVersion + capabilities）→ 服务端返回版本与能力 → 客户端发 `notifications/initialized` |
| 认证 | 标准 HTTP 认证头（Bearer / API Key）；OAuth 2.1 授权流程为可选增强 |
| 版本协商 | 客户端声明支持的 protocolVersion 集合，服务端选择交集；不兼容时返回错误 |

**核心方法**（本设计消费子集）：

| 方法 | 用途 |
|------|------|
| `initialize` / `notifications/initialized` | 会话握手 |
| `tools/list` | 拉取工具清单（name + description + inputSchema） |
| `tools/call` | 执行工具（参数 JSON → 内容块结果，含 `isError` 标记） |
| `notifications/tools/list_changed` | 服务端工具列表变更通知（可选监听） |

### 1.3 Rust 生态：rmcp 为事实标准

项目早期调研（`docs/design/方案对比.md` §2.1）已选定 **rmcp**（官方 SDK，⭐官方维护）：

- client + server 双角色，支持 stdio + streamable HTTP 双传输
- `#[tool]` 宏自动生成 JSON Schema（本项目 Tool trait 的 schema 设计借鉴其思路）
- 本项目角色为 **client**：`features = ["client", "transport-streamable-http-client-reqwest"]`
- 本设计**只启用 streamable HTTP 传输 feature**，不引入 child-process 传输（对应决策 3：仅支持一种传输形式）

### 1.4 与 MAS-Rust 现状的契合点

| 项目现状 | 对 MCP 设计的意义 |
|---------|------------------|
| 已有 `mcp-enable` 配置项（占位，未接入） | 开关已预留，本设计直接激活 |
| Tool trait + ToolRegistry + ToolSpec | MCP 工具适配为 `Tool`，注册/注入/调度零改造 |
| registry 注释"内置 + 未来 MCP/A2A 适配" | 架构已为 MCP 预留落位 |
| Skill 扩展层管理范式（agent_skills 表 + CLI 管理 + shared 高层函数） | 管理路径直接复用该范式，租户心智一致 |
| Hook 引擎（PreToolUse/PostToolUse） | MCP 工具调用自动纳入审计与拦截管线 |
| `tool-timeout-secs` 配置 | MCP 远程调用天然慢，复用超时防线 |

---

## 二、核心设计决策

### 决策 1：管理方式对齐 Skill——DB 建表 + 增删改查，不做配置文件热读

MCP server 注册信息（端点、认证、启用状态）作为**管理数据**存 PostgreSQL（`agent_mcp_servers` 表），提供 CLI `mas mcp` 子命令做增删改查；**不以配置文件或环境变量为真相源**。

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| DB 建表 + CLI CRUD（采纳） | 与 skill 管理范式一致；多租户隔离天然；启用状态可运行时切换；审计留痕 | 需建表迁移 | 采纳 |
| 配置文件声明（toml 内 servers 数组） | 实现最快 | 无法按租户隔离、无法运行时启停、重启才生效、无审计 | 放弃 |
| 环境变量 / 约定扫描 | 零管理界面 | 无发现性、无隔离、租户不可自管理 | 放弃 |

### 决策 2：运行时动态装配——首 turn 拉工具列表，动态注册进 ToolRegistry

**不在启动时加载全部 MCP 工具**，而是在会话**首 turn**（`LoopEngine::run()` 的 INIT 阶段、首次 REASON 之前）从 DB 拉取启用状态的 server 列表 → 逐个握手（initialize + tools/list）→ 将每个远程工具包装为 `McpTool`（实现 `Tool` trait）→ 注册进 `ToolRegistry`。装配失败（网络不通、握手失败）仅跳过该 server（warn + 记状态），不阻断 loop。

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 首 turn 动态装配（采纳） | 按会话按需加载；故障隔离；配置变更下次会话生效；纯内存模式天然不加载 | 首 turn 有握手延迟（可并行化） | 采纳 |
| 启动时全量加载 | 首 turn 无延迟 | 不可用 server 拖垮启动；工具数膨胀常驻上下文；无法按租户隔离 | 放弃 |
| 懒加载（模型提到才连） | 上下文最省 | 工具未注册则模型无从知晓/调用，鸡生蛋问题；违反"注册表即真相源" | 放弃 |

### 决策 3：仅支持 Streamable HTTP 一种传输形式（2025-06-18 稳定版）

只实现 **Streamable HTTP** 客户端传输，**不做 stdio**（不启动本地子进程 server）。

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 仅 Streamable HTTP（采纳） | 云端沙箱定位匹配（无本地子进程场景）；单传输实现简单；与"远程工具接入"定位一致 | 无法接本地 stdio server | 采纳 |
| stdio + HTTP 双传输 | 覆盖面最广 | 沙箱内 spawn 外部进程面扩大、安全防线成本高、与定位不符 | 放弃 |
| 2026-07-28 无状态核心 | 传输更简单、无 session 管理 | **RC 未转正**，SDK 支持未知 | 放弃（观察项） |

### 决策 4：安全——信任确认 + 密钥加密存储 + hook 审计复用

- `mas mcp add` 时对 endpoint 做**连接测试**（initialize + tools/list），展示工具清单后经用户确认（`--yes` 跳过但审计留痕）
- 认证密钥（Bearer / API Key）**加密存储**（DB 密文列 + 本地主密钥），禁止明文落库
- MCP 工具调用自动走既有 PreToolUse/PostToolUse hook 审计管线，零改造

---

## 三、表设计与存储布局

### 3.1 `agent_mcp_servers` 表（migration `m2026xxxx_000001_agent_mcp_servers.rs`）

固定四字段（id / created_at / updated_at / deleted_at）+ `tenant_id`，业务字段：

| 字段 | 类型 | 说明 |
|------|------|------|
| `name` | VARCHAR(64) | server 名，唯一约束 `(tenant_id, name, deleted_at)`（与 skill 同名策略一致） |
| `description` | TEXT | 用途描述（CLI list 展示） |
| `endpoint` | VARCHAR(512) | Streamable HTTP URL |
| `transport` | VARCHAR(16) | 本期固定 `"streamable_http"`（预留枚举语义） |
| `auth_type` | VARCHAR(16) | `none` / `bearer` / `api_key` |
| `auth_secret` | VARCHAR(512) | 加密存储的密钥（密文；无认证为 NULL） |
| `enabled` | BOOLEAN | 启用状态（首 turn 装配过滤；默认 true） |
| `status` | VARCHAR(16) | 运行态探针：`unknown` / `connected` / `failed`（管理信息，非装配依据） |
| `last_error` | TEXT | 最近一次握手/调用失败原因（NULL = 无） |
| `last_synced_at` | BIGINT | 最近一次成功 tools/list 时间戳（NULL = 未同步） |

索引：`idx_agent_mcp_servers_tenant (tenant_id, enabled)`。

Entity 用 `entity_base_with_tenant!` 宏（对齐 `agent_skills` 做法，coding-rule §4），`source` 类枚举字段存字符串、边界转换（对齐项目既有模式）。

### 3.2 存储布局

```
src/migration/m2026xxxx_000001_agent_mcp_servers.rs   ← 建表迁移（mod.rs 登记）
src/shared/models/agent.rs                             ← AgentMcpServer Entity
src/shared/db/mcp_store.rs                             ← 高层函数（管理路径专用）
src/agent/external/mcp/                                ← 运行时装配（loader + adapter）
src/cli/mcp.rs                                         ← mas mcp 子命令
```

### 3.3 高层函数（shared/db/mcp_store.rs，对齐 skill_store）

```rust
pub async fn list_servers(db, tenant_id, only_enabled) -> Vec<McpServerMeta>   // 查询
pub async fn upsert_server(db, tenant_id, meta, auth_secret_opt) -> ()        // 新增/更新（幂等）
pub async fn delete_server(db, tenant_id, name) -> ()                         // 软删除
pub async fn set_server_enabled(db, tenant_id, name, enabled) -> ()           // 启停
pub async fn set_server_status(db, tenant_id, name, status, last_error) -> () // 装配结果回写
```

管理路径与运行时主路径分离：`mcp_store` 是管理写入口（CLI），LoopEngine 运行时不写 server 表（工具执行结果写入 `agent_tool_executions` 走 checkpoint，不触碰 coding-rule §10.1 红线）。

---

## 四、运行时架构

### 4.1 模块划分（`src/agent/external/mcp/`）

```
src/agent/external/mcp/
├── mod.rs        ← 装配入口 load_and_register()
├── loader.rs     ← 查 DB 启用列表 → 并行握手 → 工具清单拉取
└── tool.rs       ← McpTool：Tool trait 适配器（name/schema/call 转发 tools/call）
```

### 4.2 首 turn 装配时序

```
LoopEngine::run() INIT 阶段（checkpoint 恢复 + start_batch 之后、首次 REASON 之前）
    ▼
load_and_register(&mut registry, db, tenant_id, timeout)
    ▼
list_servers(db, tenant_id, only_enabled=true)          // ① 查启用 server
    ▼ 并行（每个 server 一条任务，整体受 tool-timeout-secs 约束）
initialize + notifications/initialized                   // ② 握手（带 auth header）
    ▼
tools/list                                              // ③ 拉工具清单
    ▼
每个工具 → McpTool { server, tool_schema }               // ④ 适配
    ▼
registry.register(Arc<McpTool>)                          // ⑤ 动态注册（重名 warn 覆盖）
    ▼
set_server_status(connected / failed + last_error)       // ⑥ 状态回写
```

装配只执行一次（成功/失败均标记，同会话不重试）；纯内存模式（`conversation_id = None`）无 DB → 跳过 MCP 装配。

### 4.3 `McpTool` 适配器（实现 `Tool` trait）

| Tool trait 成员 | McpTool 实现 |
|----------------|-------------|
| `name()` | 远程工具名（registry 重名时 warn 覆盖，既有语义） |
| `description()` / `schema()` | `tools/list` 返回的 description / inputSchema 直通 |
| `read_only()` | 默认 false（MCP 无只读声明，保守串行） |
| `call(args, ctx)` | 转发 `tools/call`，流式响应聚合为文本 → `ToolResult`；`isError` 映射 `is_error = true`；超时/网络错误 → `is_error = true`（模型可自我修正） |

`McpTool` 内部持有共享的 rmcp client（Arc），多个工具共享同一 server 会话。

### 4.4 与既有系统的集成点

| 集成点 | 方式 |
|--------|------|
| ToolRegistry | 动态注册（首 turn），`tool_specs()` 自动携带 MCP 工具注入 LLM tools 参数（loop_engine.rs:439 无需改动） |
| Hook 引擎 | 工具调用统一走 dispatch（loop_engine.rs:594 起），PreToolUse/PostToolUse 与审计自动覆盖 |
| 超时防线 | 复用 `tool-timeout-secs`（握手与 tools/call 均受约束） |
| 配置 | `mcp-enable` 激活开关（true 才装配）；`tool-timeout-secs` 复用；新增 `mcp-max-servers`（单会话装配上限，默认 10，防注册表膨胀） |
| 密钥 | 进程内解密后注入 Authorization header，明文不落日志 |

### 4.5 CLI 管理命令（`mas mcp`，对齐 `mas skill`）

| 子命令 | 行为 |
|--------|------|
| `mas mcp list` | 列出 server（name / endpoint / auth_type / enabled / status / last_synced_at） |
| `mas mcp add <endpoint> --name <name>` | 连接测试（握手 + tools/list）→ 展示工具清单 → 确认后落库（`--yes` 跳过确认，审计留痕） |
| `mas mcp remove <name>` | 软删除 |
| `mas mcp enable/disable <name>` | 运行时启停（下次会话装配生效） |
| `mas mcp inspect <name>` | 重新握手并打印当前工具清单（诊断用） |

认证输入：`--auth-type bearer/api_key --auth-secret <secret>`（交互模式从 stdin 读，避免进 shell 历史）。

---

## 五、明确不做（一期边界）

- **stdio 传输**：不支持本地子进程 MCP server（决策 3）
- **resources / prompts 能力**：只消费 `tools/list` / `tools/call`；resources/prompts 延后（模型侧无读取通道，优先级低）
- **OAuth 2.1 授权流程**：仅静态 Bearer / API Key；OAuth 授权码流程延后
- **tools/list_changed 监听**：GET 长连接监听延后，工具变更靠会话级重新装配感知
- **MCP server 端**：本项目只做 client
- **会话复用**：每个会话独立握手，不跨会话缓存连接（保持无状态隔离，后续可按需优化）

---

## 六、2026-07-28 发布候选版观察项

2026-07-28 RC 引入"无状态核心"（弱化握手、session 移除、请求缓存、授权收紧）。本设计**按 2025-06-18 稳定版实现**，理由：

1. RC 未转正，rmcp SDK 支持状态未知，先行实现存在返工风险
2. 本设计的表结构与 CLI 管理面不受协议版本影响，升级成本集中在传输层适配器
3. 升级路径已预留：仅需替换 `external/mcp/tool.rs` 的 client 构造与调用方式，`McpTool` 接口与注册时序不变

待 RC 转正且 rmcp 支持后，单独评审是否迁移。

---

## 七、实施路线建议（供 `/mas-plan` 拆分）

| 步骤 | 内容 | 依赖 |
|------|------|------|
| 1 | 配置扩展（`mcp-max-servers`）+ `McpServerMeta` 共享类型（shared/schema/mcp.rs） | 无 |
| 2 | 迁移建表 `agent_mcp_servers` + Entity + `shared/db/mcp_store.rs` 高层函数 | 1 |
| 3 | rmcp client 封装 + Streamable HTTP 连接（initialize + auth header） | 1 |
| 4 | `McpTool` 适配器 + `load_and_register` 装配（含状态回写） | 2, 3 |
| 5 | LoopEngine 首 turn 集成（INIT 阶段装配挂点） | 4 |
| 6 | CLI `mas mcp`（list / add / remove / enable / disable / inspect）+ 信任确认 | 2, 3 |
| 7 | 契约同步（spec/database-contract.md、migration-contract.md）+ 测试 | 全 |

---

## 八、参考来源

- [MCP 规范（Specification）](https://modelcontextprotocol.io/specification) — 2025-06-18 稳定版传输层（Streamable HTTP）
- [rmcp（MCP Rust SDK，官方）](https://docs.rs/rmcp) — client + streamable-http feature
- [MCP 2026-07-28 发布候选版变更说明](https://github.com/microsoft/mcp-for-beginners/blob/main/translations/zh-CN/01-CoreConcepts/mcp-2026-07-28-release-candidate.md) — 无状态核心观察项
- 项目内调研：`docs/design/方案对比.md`（rmcp 选型）、`docs/design/skill-扩展层-方案设计.md`（管理范式参考）
