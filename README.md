# FacAI · 多租户智能体工厂（fac-ai-rs）

> **一句话定位**：用 Rust 从零实现、可私有化部署的「智能体工厂」——把 Claude Code 式的 Agent 主循环产品化，做成可管理、可扩展、可计费的多租户平台。
>
> **One-liner**: A self-hosted, multi-tenant agent factory in Rust — the Claude Code-style agent loop turned into a manageable, extensible and billable platform.

**中文** | [English](#english)

---

## 要解决的问题

企业想把自己的数据、工具和流程接进大模型，但常见的「套壳聊天页」缺四件事：

1. **工具执行不可控**——模型能调什么、能写哪些文件、脚本能跑多久，没有硬边界；
2. **长任务不可恢复**——进程崩了、页面刷新了，跑到一半的 Agent 就丢了；
3. **多租户与成本不可管**——谁用了多少 token、花了多少钱、能看到哪个 Agent，平台侧说不清；
4. **能力不可扩展**——接一个新工具就要改一次代码。

FacAI 把这四件事做成平台能力：主循环 + 工具注册表 + Hook 拦截 + MCP / Skill 扩展 + PG 队列异步执行 + 租户隔离与用量计费。

---

## 架构总览

![FacAI 运行时数据流](docs/diagrams/fac-ai-rs-dataflow.svg)

*图 1：一次对话的运行时数据流。gateway 只负责鉴权、入队与 SSE 桥接；worker 独立消费任务并执行主循环；PostgreSQL 存状态，Redis Stream 承载当前 turn 的实时事件。*

| 视图 | 图 |
|---|---|
| 数据流（上图） | [SVG](docs/diagrams/fac-ai-rs-dataflow.svg) · [PNG](docs/diagrams/fac-ai-rs-dataflow.png) · [Mermaid](docs/diagrams/fac-ai-rs-dataflow.mmd) |
| 单机部署形态 | [SVG](docs/diagrams/fac-ai-rs-deployment.svg) · [PNG](docs/diagrams/fac-ai-rs-deployment.png) · [Mermaid](docs/diagrams/fac-ai-rs-deployment.mmd) |
| 关键失败恢复路径 | [SVG](docs/diagrams/fac-ai-rs-failure-recovery.svg) · [PNG](docs/diagrams/fac-ai-rs-failure-recovery.png) · [Mermaid](docs/diagrams/fac-ai-rs-failure-recovery.mmd) |

**三段式架构**（依赖只能自上而下）：

```
入口层   main.rs / cli/
应用层   agent / gateway / worker / migration / mcp_server
共享层   shared（config · schema · models · db · mcp · redis · auth · policy · logger）
```

主循环只有一条：`reason → tool → feedback`，直到 `finish`、挂起（HITL）、预算耗尽、用户停止或不可恢复错误。模型、工具、Hook、上下文管理都挂在同一条循环上，不为场景复制编排逻辑。

---

## 截图 / GIF 占位说明

> 本仓库当前**没有**提交运行截图。下面三处是首屏建议补齐的视觉证据，按顺序补即可，不要用设计稿冒充实拍。

| 位置 | 内容 | 采集要求 |
|---|---|---|
| `docs/assets/screenshots/chat.png` | 对话工作台：一次包含工具调用与流式回答的完整对话 | 露出左侧会话列表、工具调用卡片、最终回答；隐去真实域名与 API Key |
| `docs/assets/screenshots/agent-console.png` | Agent / Skill / MCP 管理页 | 展示资源列表与绑定关系，证明「平台」而不只是「聊天」 |
| `docs/assets/gifs/tool-loop.gif` | 12–20 秒：发送 → 工具卡片出现 → 流式输出 → 产物预览 | 1080p、≤8MB、首帧即对话页；录屏时用固定测试数据 |

配套前端 [fac-ai-panel](https://github.com/Facai200809/fac-ai-panel) 的仓库内已有可用的真实界面截图（模型管理、知识库管理），可作为管理面证据直接引用。

---

## 一条命令跑起来

前置：Rust 1.85+、PostgreSQL 14+、Redis 6+、Deno 1.40+。验证内核只需一条命令——纯内存模式不连数据库，LLM 端点由环境变量注入：

```bash
LLM_BASE_URL=https://api.deepseek.com LLM_PROVIDER=deepseek \
LLM_API_KEY=sk-xxx LLM_MODEL=deepseek-chat \
cargo run agent run "用一句话介绍你自己"
```

> LLM 资源已数据库化（ADR-033），CLI 模式因此改为从 `LLM_*` 环境变量读取端点，不再读配置文件里的 api-key。

跑完整服务（两个独立进程）：

```bash
cargo run migration            # 首次建表
cargo run gateway              # HTTP + SSE
cargo run worker               # PG 队列消费 + 主循环
```

生产单机部署：

```bash
bash scripts/deploy.sh deploy  # 校验/安装沙箱依赖 → 编译 release → 停旧 → 启新 → 状态确认
```

> 当前只建议**单机双进程**部署（gateway + worker 共用 PG / Redis / workspace）；接入外部平台时再加一个 `open-gateway`。分机与多实例形态已推演但未启用，详见 `DEPLOYMENT.md`。

---

## 实测指标

> 口径：**代码静态清点**（commit [`f4b3b89`](https://github.com/Facai200809/fac-ai-rs/commit/f4b3b89)，2026-12-21），不是压测或线上数据。每项都给了可复现命令，欢迎抽查。

| 指标 | 数值 | 复现命令 |
|---|---:|---|
| Rust 源码行数 | 72,898 | `find src -name '*.rs' \| xargs wc -l \| tail -1` |
| 内置工具 | 15 | `grep -rn 'fn name(&self)' -A2 src/agent/tool/builtin \| grep -c '"'` |
| 测试函数 | **1,210**（`#[test]` 886 + `#[tokio::test]` 324） | `grep -rc '#\[test\]\|#\[tokio::test' --include=*.rs src \| awk -F: '{s+=$2} END{print s}'` |
| 其中依赖活体环境的用例 | 150（`#[ignore]`） | `grep -rn '#\[ignore' --include=*.rs src \| wc -l` |
| 数据库迁移 | 31 | `ls src/migration/m*_*.rs \| wc -l` |
| 架构决策记录（ADR） | 67 | `ls decisions/*.md \| grep -v 'README\|TEMPLATE' \| wc -l` |
| 网关业务 handler 域 | 18 | `ls src/gateway/handler/business \| grep -v '^mod.rs$' \| wc -l` |

**已修正**：旧版 README 写「261 个单元测试」，与当前代码不符；按上面的口径应为 **1,210 个测试函数**（其中 150 个需活体 PostgreSQL / Redis，默认 `#[ignore]`）。本仓库未在 CI 中执行全量测试，故不宣称通过率。

---

## 技术栈

| 领域 | 技术 |
|---|---|
| 语言 | Rust 2024 edition |
| Web | axum 0.8 + tower-http + utoipa / Swagger UI |
| 数据 | sea-orm 2.0 + PostgreSQL；Redis（deadpool-redis） |
| LLM | genai 0.6（OpenAI / DeepSeek / Anthropic / Gemini / Ollama） |
| 脚本沙箱 | Deno（V8 隔离）+ uv venv Python（白名单库 + setrlimit） |
| 认证 | JWT（jsonwebtoken）+ Argon2 |

---

## 文档

| 文档 | 内容 |
|---|---|
| [ARCHITECTURE.md](./ARCHITECTURE.md) | 分层边界与依赖红线 |
| [DEPLOYMENT.md](./DEPLOYMENT.md) | 部署形态与分机策略推演 |
| [spec/](./spec/) | 行为契约（API / 数据库 / 认证 / 迁移 / Agent） |
| [decisions/](./decisions/) | 67 篇 ADR，记录「为什么这么做」 |
| [docs/plans/](./docs/plans/) | 分步实现计划 |

---

<a id="english"></a>
## English

### What it is

FacAI is a **multi-tenant agent platform written in Rust**, built around a single Claude Code-style master loop: `reason → tool → feedback`, with budget guardrails, hook interception, MCP / Skill extension layers, HITL suspension and resumption, and per-tenant usage billing.

### The problem

Teams want their own data and tools connected to LLMs, but typical chat wrappers lack hard boundaries on tool execution, crash-safe long-running tasks, tenant-level resource control, and a real extension mechanism. FacAI turns those into platform primitives instead of one-off glue code.

### Architecture

See the runtime data-flow diagram above: the gateway only authenticates, enqueues jobs and bridges SSE; workers independently claim jobs from PostgreSQL and run the loop; Redis Streams carry the current turn's raw AG-UI events; every step is persisted through a single transactional checkpoint.

### Quick start

```bash
LLM_BASE_URL=https://api.deepseek.com LLM_PROVIDER=deepseek \
LLM_API_KEY=sk-xxx LLM_MODEL=deepseek-chat \
cargo run agent run "introduce yourself in one sentence"   # in-memory, no DB

cp src/shared/config/config.example.toml src/shared/config/config.toml
cargo run migration && cargo run gateway   # full service needs PostgreSQL/Redis
cargo run worker
```

### Verified metrics (static snapshot, not a benchmark)

72,898 lines of Rust · 15 built-in tools · **1,210 test functions** (150 `#[ignore]`, need live PostgreSQL/Redis) · 31 migrations · 67 ADRs · commit `f4b3b89`.

> The previous README claimed 261 unit tests; that number no longer matched the code. No pass-rate claim is made because full tests are not run in CI.
