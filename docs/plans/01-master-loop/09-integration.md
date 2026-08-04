# 步骤 9：集成与验证

> 文件：`src/agent/mod.rs`（改造）+ `src/cli/agent.rs`（改造）+ `Cargo.toml`
> 依赖：步骤 1~8 全部

---

## 目标

将前 8 步的所有模块组装起来，通过 `mas agent run "问题"` 命令跑通完整的 master loop 闭环。这是整个计划的验收点。

---

## 模块结构

```
src/agent/
├── mod.rs              ← 改造：run() 接收用户输入，组装并启动 LoopEngine
├── tool/               ← 工具子系统（步骤 1/2/7/8 产出）
│   ├── mod.rs          ←   pub use trait::* / registry::*; pub mod builtin;
│   ├── trait.rs        ←   Tool trait + ToolContext + ToolSpec
│   ├── registry.rs     ←   ToolRegistry
│   └── builtin/        ←   内置工具 + register_builtin_tools()
├── hook/               ← Hook 引擎（步骤 3）
├── session.rs          ← Session（步骤 4）
├── loop_engine.rs      ← LoopEngine（步骤 6）
└── provider/           ← LLM Provider（步骤 5）

src/cli/
├── agent.rs            ← 改造：agent run 子命令解析用户输入

src/shared/config/
└── loader.rs           ← 扩展：新增 agent runtime 相关配置
```

---

## 9.1 现状与改造

### 现有 agent run 逻辑

```rust
// 当前 src/agent/mod.rs
pub async fn run(cfg: &AppConfig, demo: Option<String>) -> anyhow::Result<()> {
    let client = provider::build_client(&cfg.agent.llm)?;
    // ... 跑 demo ...
}
```

### 改造后

```rust
// src/agent/mod.rs
pub mod tool;         // 工具子系统：trait + registry + builtin
pub mod hook;         // Hook 引擎
pub mod session;      // 会话与预算
pub mod loop_engine;  // 状态机核心循环
pub mod provider;     // LLM Provider 适配

use crate::shared::config::loader::AppConfig;

/// Agent 命令入口
///
/// `agent run "问题"`  → 启动 master loop
/// `agent demo chat`   → 原有 provider demo（保留）
pub async fn run(cfg: &AppConfig, cmd: AgentCommand) -> anyhow::Result<()> {
    match cmd {
        AgentCommand::Run { conversation_id, input, max_turns } => {
            run_loop(cfg, conversation_id, &input, max_turns).await
        }
        AgentCommand::Demo { kind } => {
            // 保留原有 demo 入口
            provider::run_demo(cfg, &kind).await
        }
    }
}

/// 启动 master loop
///
/// **conversation_id 为 Some 时**：走 DB 持久化——由调用方创建 conversation 并传入 id，
/// agent 层不负责创建。生产调用链：前端 → gateway 创建 conversation → 一边发任务给
/// agent（传 id），一边直接返回 id 给前端。
///
/// **conversation_id 为 None 时**：纯内存模式——不做任何持久化，不连 DB，
/// 适合本地调试和快速验证。Session 用 `new_in_memory` 初始化。
async fn run_loop(
    cfg: &AppConfig,
    conversation_id: Option<i64>,
    user_input: &str,
    max_turns: usize,
) -> anyhow::Result<()> {
    // 1. 构造 Provider
    let provider = provider::build_provider(&cfg.agent.llm)?;

    // 2. 构造工具注册表
    //    workspace 不再在构造时传入，运行时从 ToolContext 动态获取
    let mut registry = tool::ToolRegistry::new();
    let deno_path = PathBuf::from(&cfg.agent.deno_path);
    tool::builtin::register_builtin_tools(&mut registry, &deno_path);

    // 3. 构造 Hook 引擎
    let mut hooks = hook::HookEngine::new();
    hooks.register(Arc::new(hook::AuditHook));
    hooks.register(Arc::new(hook::DoomLoopHook::new(10, 5)));

    // 4. 根据 conversation_id 是否存在分两条路径
    let outcome = match conversation_id {
        Some(conv_id) => {
            // ── DB 持久化模式 ──
            let db = crate::shared::db::connector::connect(&cfg.database).await?;
            let ctx = crate::shared::db::agent_store::ConversationContext::new(db, conv_id).await?;
            ctx.update_status("running", 0, 0.0).await?;

            let session_config = session::SessionConfig {
                system_prompt: MASTER_SYSTEM_PROMPT.to_string(),
                workspace_root: PathBuf::from(&cfg.agent.workspace),
                max_turns,
                max_cost_usd: cfg.agent.max_cost_usd,
                ..Default::default()
            };
            let mut session = session::Session::new(
                session_config,
                conv_id,
                ctx.tenant_id,
                ctx.user_id,
            );
            session.ensure_workspace().await?;

            let engine = loop_engine::LoopEngine::new(provider, registry, hooks, Some(ctx));
            engine.run(&mut session, user_input).await?
        }
        None => {
            // ── 纯内存模式（不连 DB，不持久化） ──
            let session_config = session::SessionConfig {
                system_prompt: MASTER_SYSTEM_PROMPT.to_string(),
                workspace_root: PathBuf::from(&cfg.agent.workspace),
                max_turns,
                max_cost_usd: cfg.agent.max_cost_usd,
                ..Default::default()
            };
            let mut session = session::Session::new_in_memory(session_config, 1, 1);
            session.ensure_workspace().await?;

            let engine = loop_engine::LoopEngine::new(provider, registry, hooks, None);
            engine.run(&mut session, user_input).await?
        }
    };

    // 5. 输出结果
    match outcome {
        LoopOutcome::Completed { text } => {
            println!("{text}");
        }
        LoopOutcome::BudgetExhausted { turns, cost_usd, partial } => {
            tracing::warn!("预算耗尽：{turns} 轮，${cost_usd:.4}");
            if let Some(partial) = partial {
                println!("（部分结果）{partial}");
            }
        }
    }

    Ok(())
}

/// Master loop 的 system prompt
const MASTER_SYSTEM_PROMPT: &str = "\
你是一个通用任务智能体。你可以使用工具完成用户的任务。\n\
\n\
可用工具包括：\n\
- run_script：执行 TypeScript 脚本处理数据（大数据分析、计算、转换）\n\
- read_data / write_data：读写 workspace 文件\n\
- web_search / web_fetch：搜索和抓取网络信息\n\
- memory_read / memory_write：读写持久记忆\n\
- http_request：发起 HTTP 请求\n\
- finish：任务完成后调用（附带总结）\n\
- ask_user：缺少必要信息时向用户提问\n\
\n\
原则：\n\
1. 大数据处理用 run_script，不要试图全量读入\n\
2. 任务完成后必须调用 finish\n\
3. 缺少必要信息时调用 ask_user 而非猜测\n\
";
```

---

## 9.2 CLI 命令改造

### 现有 CLI

```rust
// 当前 src/cli/agent.rs
pub struct AgentArgs {
    pub demo: Option<String>,
}
```

### 改造后

```rust
// src/cli/agent.rs
use clap::Subcommand;

/// Agent 子命令
#[derive(Subcommand, Debug)]
pub enum AgentCommand {
    /// 启动 master loop 执行任务
    ///
    /// `--conversation-id` 可选：
    /// - 传入时走 DB 持久化（消息/审计/记忆全部落盘）
    /// - 不传时走纯内存模式（不做任何持久化，适合本地调试）
    ///
    /// 生产场景由 gateway 创建 conversation 后传入 id。
    Run {
        /// 关联的 Conversation ID（可选，不传则纯内存模式）
        #[arg(long)]
        conversation_id: Option<i64>,

        /// 用户输入的任务描述
        input: String,

        /// 最大轮次（覆盖配置）
        #[arg(long, default_value = "50")]
        max_turns: usize,
    },
    /// Provider 验证 demo（保留）
    Demo {
        kind: Option<String>,
    },
}
```

### main.rs 分发

```rust
// src/main.rs 中 agent 子命令匹配
Some(Commands::Agent(cmd)) => {
    agent::run(&cfg, cmd).await?;
}
```

---

## 9.3 配置扩展

在 `AppConfig::AgentConfig` 中新增运行时配置字段：

```rust
// src/shared/config/loader.rs

pub struct AgentConfig {
    // ── 现有字段 ──
    #[serde(rename = "mcp-enable")]
    pub mcp_enable: bool,
    #[serde(rename = "skill-enable")]
    pub skill_enable: bool,
    #[serde(rename = "a2a-enable")]
    pub a2a_enable: bool,
    pub llm: LlmConfig,

    // ── 新增字段 ──
    /// 沙箱 workspace 根目录
    #[serde(rename = "workspace")]
    pub workspace: String,

    /// Deno 二进制路径
    #[serde(rename = "deno-path")]
    pub deno_path: String,

    /// 默认最大轮次
    #[serde(rename = "max-turns")]
    pub max_turns: usize,

    /// 默认成本上限（美元）
    #[serde(rename = "max-cost-usd")]
    pub max_cost_usd: f64,

    /// 单次工具超时（秒）
    #[serde(rename = "tool-timeout-secs")]
    pub tool_timeout_secs: u64,
}
```

### config.toml 同步

```toml
[agent]
mcp-enable = false
skill-enable = false
a2a-enable = false

# 新增
workspace = "./workspace"
deno-path = "deno"
max-turns = 50
max-cost-usd = 5.0
tool-timeout-secs = 30

[agent.llm]
# ... 现有 ...
```

> 同步更新 `config.example.toml`，保持三处一致（config.toml + config.example.toml + loader.rs）。

---

## 9.4 Cargo.toml 依赖更新

```toml
[dependencies]
# 现有 ...
genai = "..."
sea-orm = "..."
# ...

# 新增
async-trait = "0.1"          # Tool trait / Hook trait 的 async fn
uuid = { version = "1", features = ["v4"] }  # Session ID
futures = "0.3"              # 并行工具调用的 join_all
regex = "1"                  # 脚本静态校验
reqwest = { version = "0.12", features = ["json"] }  # http_request / web_fetch
# tokio 已有，复用
```

---

## 9.5 验收场景

> **两种运行模式**：
> - **纯内存模式**（不传 `--conversation-id`）：不连 DB，不持久化，适合本地快速验证
> - **持久化模式**（传 `--conversation-id`）：走 DB，消息/审计/记忆全部落盘
>
> **集成测试场景说明**：需要持久化的场景（6/7）在集成测试脚本中通过
> `shared/db` 层的 `operator::insert` 创建 conversation 记录获取 id，
> 再传给 `run_loop`。CLI 手动测试时可先通过 gateway API 创建 conversation。

### 场景 1：基本对话（无工具）——纯内存模式

```bash
# 不传 --conversation-id，纯内存模式，快速验证
mas agent run "用三句话介绍 Rust 的所有权系统"
```

期望：
- LoopEngine INIT → REASON → EndTurn
- 1 轮即完成，打印 LLM 回答
- 不连 DB，无持久化

### 场景 2：单工具调用——纯内存模式

```bash
mas agent run "查一下北京今天的天气"  # 配合 mock 工具或 http_request
```

期望：
- REASON → ToolUse → DISPATCH → FEEDBACK → REASON → EndTurn
- 2 轮完成，工具执行后有最终回答

### 场景 3：脚本工具——纯内存模式

```bash
# 准备测试数据
echo "name,score\nalice,90\nbob,85\nalice,95" > workspace/test.csv

mas agent run "分析 workspace/test.csv 的数据，按 name 统计平均分"
```

期望：
- LLM 生成聚合脚本 → run_script 执行 → 返回统计结果 → LLM 做结论分析
- 验证 LLM 推理 + 脚本计算的分工模式

### 场景 4：预算熔断——纯内存模式

```bash
mas agent run "做一个复杂任务" --max-turns 2
```

期望：
- 2 轮后 BudgetExhausted，输出部分结果和警告

### 场景 5：doom_loop 检测

模拟 agent 反复调用相同工具（可用 mock provider），验证 DoomLoopHook 拦截。

### 场景 6：消息持久化验证——持久化模式（集成测试）

集成测试脚本（`src/test/integration/`）中创建 conversation 后验证持久化：

```rust
// 集成测试伪代码
let db = shared::db::connector::connect(&cfg.database).await?;

// 测试脚本负责创建 conversation
let conv = conversation::ActiveModel {
    tenant_id: Set(1),
    user_id: Set(1),
    title: Set("测试会话".into()),
    status: Set("pending".into()),
    ..Default::default()
};
let conv_record = operator::insert(&db, conv).await?;
let conv_id = conv_record.id;

// 启动 agent loop（持久化模式）
agent::run_loop(&cfg, Some(conv_id), "用一句话介绍 Rust", 50).await?;

// 验证 DB 落盘
// - chat_messages 表有完整的消息记录（user + assistant）
// - chat_conversations.status 为 completed
// - chat_conversations.total_turns >= 1
```

### 场景 7：工具执行审计验证——持久化模式（集成测试）

同场景 6，集成测试中创建 conversation 后执行含工具调用的任务：

```rust
// 集成测试伪代码
let conv_id = create_test_conversation(&db).await?;
agent::run_loop(&cfg, Some(conv_id), "查一下北京今天的天气", 50).await?;

// 验证 DB 落盘
// - agent_tool_executions 表有工具执行记录
// - 记录包含 tool_name / args / result_summary / duration_ms / is_error
// - conversation_id 正确关联
```

---

## 9.6 src/agent/mod.rs 最终模块登记

```rust
//! Agent 核心运行时——Master Loop
//!
//! 架构：
//! - LoopEngine：tool-use 状态机核心循环
//! - Provider：LLM 推理抽象层
//! - ToolRegistry：工具注册与查找
//! - HookEngine：工具调用拦截/审计
//! - Session：会话状态与预算

pub mod tool;         // 工具子系统：trait + registry + builtin
pub mod hook;         // Hook 引擎
pub mod session;      // 会话与预算
pub mod loop_engine;  // 状态机核心循环
pub mod provider;     // LLM Provider 适配
```

---

## 9.7 实施顺序建议

```
阶段 1（基础类型，可并行）：
  步骤 1 核心数据结构（含 ToolContext 扩展）
  步骤 5 Provider trait 改造
    → 跑通 "Provider trait + 现有 genai" 编译

阶段 2（基础设施 + 数据模型，可并行）：
  步骤 2 Registry
  步骤 3 Hook
  步骤 4 Session + 数据模型改造 + agent_store
    → 迁移建表（migration）
    → 跑通 "agent_store + session + registry + hook" 编译

阶段 3（核心汇聚）：
  步骤 6 LoopEngine（含 ConversationContext 持久化 + 最终状态更新）
    → 跑通 "LoopEngine + Provider + Registry（空工具）" 编译
    → 验收场景 1（纯对话——纯内存模式）
    → 验收场景 6（消息持久化——集成测试）

阶段 4（核心工具）：
  步骤 7 ScriptTool
    → 验收场景 3（脚本分析）

阶段 5（完整工具集）：
  步骤 8 其余工具
    → 验收场景 2（单工具调用）
    → 验收场景 7（工具执行审计）

阶段 6（集成验证）：
  步骤 9 CLI + 配置 + 完整验收
    → 全部验收场景通过
```

---

## 9.8 设计要点

1. **渐进式验证**：每完成一个步骤就验证编译和基本功能，不要堆到最后一起测。特别是步骤 6（LoopEngine）完成后，即使只有空工具集，也能跑通纯对话场景。

2. **保留 demo 入口**：原有 `agent demo` 命令保留，作为 provider 连通性验证工具。`agent run` 是新的主命令。

3. **conversation 生命周期归属**：`conversation_id` 由调用方创建并传入，agent 层不负责创建 conversation。生产调用链：前端 → gateway 创建 conversation 记录 → 一边发任务给 agent（传 `conversation_id`），一边直接返回 id 给前端。这样前端可以立即拿到 id 去轮询状态，不需要等 agent 跑完。集成测试中由测试脚本通过 `shared/db` 层创建 conversation。

4. **双模式运行**：`conversation_id` 为 `Option<i64>`——不传时走纯内存模式（不连 DB，不持久化，适合本地快速验证 LLM 连通性和工具逻辑），传入时走 DB 持久化（消息/审计/记忆全部落盘）。

5. **LoopEngine 最终状态落盘**：LoopEngine 已通过 `store: Option<ConversationContext>` 天然支持双模式（None 时所有持久化自动跳过）。唯一需要补的是持久化模式下循环结束后的最终状态更新——当前 `run()` 只在循环中更新 `"running"`，返回前需补一行 `update_status("completed" / "budget_exhausted")`。

6. **config 三处同步**：新增 agent 配置字段时，`config.toml`、`config.example.toml`、`loader.rs` 必须同步更新，`validate()` 中增加校验（如 workspace 路径存在性检查）。

7. **workspace 目录管理**：当前阶段用配置路径（`./workspace`），未来由沙箱管理模块动态分配。目录不存在时自动创建。

8. **system prompt 可配置**：当前硬编码 `MASTER_SYSTEM_PROMPT`，未来应支持从文件或配置读取，便于不同场景定制 agent 行为。

---

## 9.9 验收清单

- [ ] `cargo check` 通过
- [ ] `cargo clippy` 无 warning
- [ ] 验收场景 1：纯对话，1 轮完成
- [ ] 验收场景 2：单工具调用，2 轮完成
- [ ] 验收场景 3：脚本分析 CSV，LLM + 脚本分工
- [ ] 验收场景 4：预算熔断正常
- [ ] 验收场景 5：doom_loop 检测生效
- [ ] 验收场景 6：消息已落盘 chat_messages
- [ ] 验收场景 7：工具执行记录已落盘 agent_tool_executions
- [ ] 脚本安全防线：未授权 import 被拦截
- [ ] 脚本安全防线：`../` 路径穿越被拦截
- [ ] config.toml / config.example.toml / loader.rs 三处同步
- [ ] `mas-selfcheck` 全部通过
