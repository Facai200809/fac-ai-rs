# FacAI — 智能体工厂

Rust 实现的多租户智能体工厂（SaaS），核心是一个仿 Claude Code 的 **master loop**：LLM 推理 → 工具调用 → 结果反馈循环，支持多 provider、可控工具执行、Hook 拦截、预算熔断。用户用自然语言描述工作流，通过 MCP 与 Skill 扩展智能体能力；智能体在租户空间内隔离可见，配套 Web 面板（fac-ai-panel）与 HTTP API。

> 当前阶段：master loop 内核、内置工具集、MCP / Skill 扩展层、多租户与用量计费已完成闭环验证并接入配套 Web 面板；A2A 协议与多 Agent 编排在推进中。

---

## 核心特性

- **Master Loop 状态机** — `reason → tool → feedback` 循环，支持轮次/成本双预算熔断、终止工具自动退出
- **多 LLM Provider** — 基于 [genai](https://crates.io/crates/genai) 统一适配 OpenAI / DeepSeek / Anthropic / Gemini / Ollama，内置模型计费表
- **Tool 系统** — `Tool` trait + `ToolRegistry` 注册中心，只读工具并行执行、有状态工具串行执行
- **Hook 引擎** — `PreToolUse`（拦截/修改）+ `PostToolUse`（审计），内置死循环检测
- **双脚本沙箱** — Deno（V8 隔离）与 Python（uv venv 白名单 + setrlimit）双运行时执行 LLM 生成的代码，静态安全校验
- **MCP 扩展** — MCP Client 动态装配远程工具，密钥 RSA 加密落库，握手重试与装配并发可配置
- **Skill 扩展** — 可插拔行为指令包 + 脚本执行，支持 zip 导入、目录白名单与热激活
- **多租户 SaaS** — 租户 / 用户 / 应用密钥体系；LLM 资源（provider / model / api-key）数据库化，RSA 分离读写侧密钥，用量计费 + 可配置模型定价
- **流式输出** — Provider 层 SSE 透传至网关与前端
- **双模式运行** — `fac agent run "问题"` 纯内存模式快速验证；`--conversation-id` 持久化到 PostgreSQL
- **严格分层架构** — 三层依赖（入口层 → 应用层 → 共享层），自动化自检守住红线

---

## 架构总览

```
┌─────────────────────────────────────────────┐
│  入口层    main.rs / cli/                    │
├─────────────────────────────────────────────┤
│  应用层    agent/   gateway/   worker/       │
├─────────────────────────────────────────────┤
│  共享层    shared/                           │
│            ├─ config/   schema/   logger/    │  ← 叶子（零跨模块依赖）
│            ├─ models/                        │  ← sea-orm Entity
│            └─ db/                            │  ← 泛型 CRUD
└─────────────────────────────────────────────┘
```

依赖只能从上往下，`use crate::` 路径禁止反向。详见 [ARCHITECTURE.md](./ARCHITECTURE.md)。

### Master Loop 循环

```
INIT → REASON(LLM 推理) → CAP(预算/状态)
                                │
                    ┌───────────┼───────────────┐
                    ▼           ▼               ▼
                EndTurn     ToolUse         预算耗尽
                    │           │               │
                Completed   DISPATCH         BudgetExhausted
                              (并行只读/串行有状态)
                                │
                            FEEDBACK ↺ 回到 REASON
```

---

## 快速开始

### 前置依赖

- Rust 1.85+（edition 2024）
- PostgreSQL 14+
- Redis 6+
- Deno 1.40+（`run_script` 工具需要）

### 配置

```bash
cp src/shared/config/config.example.toml src/shared/config/config.toml
# 编辑 config.toml，填入数据库、Redis、LLM API Key 等信息
```

关键配置项：

```toml
[agent.llm]
base-url = "https://api.deepseek.com"
provider = "deepseek"          # openai / deepseek / anthropic / gemini / ollama
api-key = "sk-xxx"
model = "deepseek-v4-flash"

[agent]
workspace = "./workspace"      # agent 工作目录
max-turns = 0                 # 单次循环最大轮次（0 = 无限制）
max-cost-cny = 5.0             # 单次循环成本上限（元，0 = 无限制）
```

### 运行

```bash
# 数据库迁移（首次运行）
cargo run migration

# 启动 agent（纯内存模式，不连数据库）
cargo run agent run "你好"

# 启动 agent（持久化模式，关联到已有 conversation）
cargo run agent run "帮我分析这段代码" --conversation-id 123

# Provider 连通性验证
cargo run agent demo chat

# 启动全部服务（gateway + worker）
# 开发态：两个独立终端分别启动（serve 命令已废弃，参见 scripts/deploy.sh 说明）
cargo run gateway
cargo run worker

# 生产部署：一键编译 + 装沙箱环境 + 停旧/启新（详见「生产部署」节）
bash scripts/deploy.sh deploy

# 后台用户管理
cargo run admin create-superadmin
```

---

## 生产部署

> **部署形态：当前阶段只建议单机部署。** 项目当前实现偏轻量应用，**暂不考虑分机部署与多实例部署**。单机形态即：一台机器上跑 gateway + worker 两个独立进程，共用 PostgreSQL 单库、Redis 单实例与本地 workspace 目录。分机形态的完整推演与将来转分机的策略见 [DEPLOYMENT.md](./DEPLOYMENT.md)。

`scripts/deploy.sh` 负责生产发布全流程：校验/安装沙箱依赖（Deno、uv、Python venv + 预装白名单库）→ 编译 release → 停旧进程 → 启新进程 → 状态确认。

gateway 与 worker 作为**两个独立进程**由 nohup 托管（`serve` 单进程串行启动已被废弃，参见脚本头部说明），PID 写入 `deploy/run/*.pid`，日志写入 `deploy/logs/*.log`。

```bash
bash scripts/deploy.sh deploy      # 全流程
bash scripts/deploy.sh status      # 查看 gateway/worker 状态
bash scripts/deploy.sh restart     # 停旧 + 启新
```

首次部署后请编辑 `deploy/config.toml`（自动基于模板生成，含数据库/Redis/JWT/LLM 密钥），再执行 `restart` 生效。沙箱二进制路径（`deno-path` / `python-path`）由脚本在**每次 start 时幂等补齐**为实际安装位置——缺失则补、仍是模板裸名则改写、已自定义则原样保留（改动前自动备份）；venv 预装白名单库为 `pandas numpy openpyxl python-docx pypdf requests jinja2 matplotlib pillow python-pptx lxml XlsxWriter pydantic`（对应 `run_python_script` 可用的库，`run_skill_script` 的 `.py` 脚本经 `VIRTUAL_ENV` 共用同一 venv）。

---

## 项目结构

```
src/
├── main.rs                        进程入口
├── cli/                           clap 命令解析与子命令分发
│
├── agent/                         Agent 核心运行时
│   ├── mod.rs                     对外入口 + AgentCommand 双模式
│   ├── loop_engine.rs             Master Loop 状态机核心
│   ├── session.rs                 Session + 上下文 + 预算管理
│   ├── context/                   上下文管理（压缩 / 温记忆 / 输出截断落盘）
│   ├── llm/                       LLM 资源装配（provider / model / api-key 数据库化）
│   ├── external/                  扩展层：mcp/（远程工具装配）+ skill/（行为指令包）+ agentdef/
│   ├── provider/                  LLM Provider 适配（genai 封装 + SSE 流式）
│   ├── tool/                      Tool trait + Registry + 内置工具集
│   │   └── builtin/               15 个内置工具（script/python/data/http/web/memory/control）
│   ├── hook/                      Hook 引擎（审计 + 死循环检测）
│   ├── store.rs                   ConversationContext（agent 层持久化）
│   └── title.rs / cancel.rs / repl.rs   标题生成 / 取消控制 / 交互式 REPL
│
├── gateway/                       HTTP 网关（axum + JWT + Swagger + SSE）
│                                  业务路由：租户/用户/应用密钥/对话/消息/LLM/MCP/Skill/记忆/用量/日志
├── worker/                        后台任务消费
├── migration/                     数据库版本化迁移
│
└── shared/                        共享层
    ├── config/                    TOML 配置 + 校验
    ├── schema/                    纯数据结构（DTO / 分页 / 请求响应体）
    ├── models/                    sea-orm Entity 定义
    ├── db/                        数据库连接池 + 泛型 CRUD
    ├── logger/                    tracing 日志初始化
    ├── auth/                      JWT + Argon2 密码
    └── redis/                     Redis 连接池
```

### 内置工具集

| 工具 | 模块 | 只读 | 终止 | 说明 |
|------|------|:----:|:----:|------|
| `run_script_by_deno` | script | | | Deno 沙箱执行 LLM 生成代码 |
| `run_python_script` | python | | | uv venv 沙箱执行 Python（白名单库 + setrlimit） |
| `read_file` | data | ✓ | | 读取工作区文件（路径安全检查 + 按行分页） |
| `write_file` | data | | | 写入工作区文件（仅限 md/json/html/ts/tsx/svg） |
| `edit_file` | data | | | 编辑工作区文件 |
| `ls_dir` | data | ✓ | | 列出目录结构 |
| `delete_file` | data | | | 删除工作区文件/目录（目录需 recursive=true；workspace 根与 .agents 禁删） |
| `http_request` | http | | | 受限 HTTP 调用（域名白名单） |
| `web_structure` | search | ✓ | | 网页结构提取 |
| `web_fetch` | search | ✓ | | 网页内容抓取 |
| `web_search` | search | ✓ | | 元搜索引擎搜索（自托管 SearXNG，可选） |
| `memory_read` | memory | ✓ | | 读取持久记忆 |
| `memory_write` | memory | | | 写入持久记忆 |
| `finish` | control | | ✓ | 正常结束循环 |
| `ask_user` | control | | ✓ | 暂停循环等待用户输入 |

---

## 开发指南

### 构建

```bash
cargo build          # 编译
cargo check --tests  # 含测试的编译检查
cargo test           # 运行全部测试（261 个单元测试；集成冒烟用例默认 #[ignore]，需活体数据库）
```

### 代码自检

项目内置自动化自检脚本，覆盖依赖方向红线、错误处理规范、Entity 约定、测试归口、行为契约同步：

```bash
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh          # 增量检查
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --all    # 全量检查
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast   # 跳过编译，仅静态检查
```

### 质量门禁（本地强制）

仓库内置 pre-commit hook（`.githooks/pre-commit`），涉及 `src/**/*.rs` 或 `.agents/` 变更时自动运行 `selfcheck.sh --fast`，红线 FAIL 会拦截提交。启用方式（仓库内共享，只需配置一次）：

```bash
git config core.hooksPath .githooks
```

说明：
- WARN 不阻塞提交（与自检语义一致，需人工确认）；`git commit --no-verify` 可绕过 hook，但 gitee CI 流水线（需在 gitee 平台开通后配置，监听 main 分支 push）是最终防线，建议补齐。
- 完整自检（含 `cargo check`）请在提交前另行运行：`bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh`

### 技术栈

| 领域 | 技术 |
|------|------|
| 语言 | Rust 2024 edition |
| Web 框架 | axum 0.8 + tower-http |
| OpenAPI | utoipa + swagger-ui |
| 数据库 | sea-orm 2.0 + PostgreSQL |
| 缓存 | redis + deadpool-redis |
| LLM | genai 0.6（统一多 provider API） |
| 脚本沙箱 | Deno（V8 隔离 + 依赖白名单） |
| 认证 | jsonwebtoken + argon2 |
| 日志 | tracing + tracing-subscriber + tracing-appender |

---

## 文档索引

| 文档 | 内容 |
|------|------|
| [ARCHITECTURE.md](./ARCHITECTURE.md) | 架构边界与依赖红线 |
| [DEPLOYMENT.md](./DEPLOYMENT.md) | 部署形态策略（当前只建议单机部署；含分机策略备查） |
| [spec/](./spec/) | 行为契约（API / 数据库 / 认证 / 迁移） |
| [docs/design/](./docs/design/) | 方案决策与调研对比 |
| [docs/plans/01-master-loop/](./docs/plans/01-master-loop/) | Master Loop 实现计划（9 步拆解） |

---

## 路线图

- [x] Master Loop 内核（LoopEngine + Session + Provider + Hook）
- [x] 内置工具集（script / python / data / http / web / memory / control，15 个）
- [x] CLI 双模式（内存 / 持久化）
- [x] HTTP Gateway + JWT 认证 + Swagger UI
- [x] 流式输出（Provider 层 SSE → 网关 → 前端）
- [x] MCP Client 接入（动态装配远程工具，密钥加密落库）
- [x] Skill 系统（可插拔行为指令包 + 脚本沙箱，热激活）
- [x] 多租户 + 用量计费（LLM 资源数据库化 + RSA 密钥分离 + 可配置定价）
- [ ] A2A 协议支持（外部 Agent 注册 / 发现 / 互操作）
- [ ] 多 Agent 编排（Orchestrator 持有多个 LoopEngine）
