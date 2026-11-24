use clap::{Parser, Subcommand};
use std::path::PathBuf;

use crate::shared::config::loader::{AppConfig, ProcessRole};

mod admin;
mod agent;
mod doc_mcp_server;
mod gateway;
mod gen_doc;
/// MCP 管理命令（pub(crate)：parse_transport 需供 test/unit/mcp_cli_transport 单测）
pub(crate) mod mcp;
mod migration;
mod open_gateway;
/// REPL 交互循环（pub(crate)：render_stream_event 需供 test/unit 单测）
pub(crate) mod repl;
mod skill;
mod test;
mod worker;

/// 命令行入口（pub：解析需在 `main.rs` 中先于配置校验发生，见 [`Cli::role`]）。
#[derive(Parser)]
#[command(name = "fac", about = "FacAI - 智能体工厂")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

/// 子命令清单（pub：`main.rs` 需在读 `role()` 前持有它）。
#[derive(Subcommand)]
pub enum Commands {
    /// 启动 Agent CLI 交互（支持 run / demo 子命令）
    Agent {
        #[command(subcommand)]
        command: agent::AgentSubCommand,
    },
    /// 启动 HTTP Gateway 服务
    Gateway,
    /// 启动开放网关服务（公网面，ADR-057）：仅 /open/v1 开放子集，不挂管理面
    OpenGateway,
    /// 启动后台 Worker
    Worker,
    /// 执行数据库迁移（版本化建表/改表）
    Migration,
    /// 知识库检索验证（ADR-065）：smoke 冒烟 / eval 数据集评测
    Kbval {
        #[command(subcommand)]
        command: crate::kbval::KbvalCommand,
    },
    /// 后台用户管理（创建超级管理员等）
    Admin {
        #[command(subcommand)]
        command: admin::AdminCommand,
    },
    /// 运行测试套件
    Test {
        #[command(subcommand)]
        command: test::TestCommand,
    },
    /// Skill 管理（list / install / remove / audit）
    Skill {
        #[command(subcommand)]
        command: skill::SkillSubCommand,
    },
    /// MCP server 管理（list / add / remove / enable / disable / inspect）
    Mcp {
        #[command(subcommand)]
        command: mcp::McpSubCommand,
    },
    /// 生成 OpenAPI 文档（默认输出 openapi.yaml，可用 -o 指定路径/格式）
    GenDoc {
        /// 输出文件路径，扩展名 .yaml/.yml 输出 YAML，.json 输出 JSON
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// 输出范围：`full`（默认，内部全量接口）/ `open`（开放子集，交付外部平台）
        #[arg(long, default_value = "full")]
        profile: String,
    },
    /// 启动 Doc MCP 服务（gateway 接口文档 MCP，ADR-029）
    DocMcpServer,
}

impl Cli {
    /// 子命令 → 进程角色（配置裁剪与校验维度，ADR-057 决策 7）。
    ///
    /// `main.rs` 在**配置校验之前**调用它：角色来自子命令，角色决定校验口径，
    /// 校验必须在「加载后立即」发生（`ARCHITECTURE.md` §4.3）。
    /// 三者构成一条链，任何一环后移都会导致「先用错误口径校验过再发现角色不对」。
    pub fn role(&self) -> ProcessRole {
        match &self.command {
            Commands::Gateway => ProcessRole::Gateway,
            Commands::OpenGateway => ProcessRole::OpenGateway,
            Commands::Worker => ProcessRole::Worker,
            Commands::Agent { .. } => ProcessRole::Agent,
            _ => ProcessRole::Maintenance,
        }
    }
}

/// 分发到对应子命令模块（配置与已解析的 CLI 由入口传入，子命令不再自行读文件 / 解析参数，
/// 见 `coding-rule.md` §7）。
pub fn run(cfg: AppConfig, cli: Cli) -> anyhow::Result<()> {
    // 配置加载后、任何策略清单被读取前注入覆盖（无 [policy] 段时回退硬编码默认）。
    crate::shared::policy::init(cfg.policy.as_ref());

    init_snowflake_per_role(&cfg, &cli.command);

    match cli.command {
        Commands::Agent { command } => agent::run(&cfg, agent::AgentArgs { command }),
        Commands::Gateway => gateway::run(&cfg),
        Commands::OpenGateway => open_gateway::run(&cfg),
        Commands::Worker => worker::run(&cfg),
        Commands::Migration => migration::run(&cfg),
        Commands::Kbval { command } => crate::kbval::run(&cfg, command),
        Commands::Admin { command } => admin::run(command, &cfg),
        Commands::Test { command } => test::run(command),
        Commands::Skill { command } => skill::run(&cfg, skill::SkillArgs { command }),
        Commands::Mcp { command } => mcp::run(&cfg, mcp::McpArgs { command }),
        Commands::GenDoc { output, profile } => gen_doc::run(&cfg, output, &profile),
        Commands::DocMcpServer => doc_mcp_server::run(&cfg),
    }
}

/// worker 相对配置 node_id 的偏移量（保证与 gateway 的 ID 位组不同，见 ADR-050）。
///
/// rs-snowflake 位布局 `id = last_time_millis<<22 | machine<<17 | node<<12 | idx`，
/// 若两个独立进程共用相同 machine/node_id，各自 idx 撞同值即产出相同 ID，
/// 落库触发主键冲突（偶发 500）。偏移后两者 node 位不同即永不碰撞。
const WORKER_NODE_OFFSET: i32 = 8;

/// open 进程相对配置 node_id 的偏移量（ADR-050 的同一教训，ADR-057 决策 11）。
///
/// 冲突根源是**共用 DB 的 ID 空间**：open 进程会写库（建影子身份、建会话、写 job）。
/// worker 用 +8、open 用 +16，模 32 后两两不等（`0~31` 的 5 位 node 字段）。
const OPEN_NODE_OFFSET: i32 = 16;

/// 按子命令角色初始化全局雪花 ID 生成器。
///
/// `init_snowflake` 底层是 `OnceLock::set`，第二次调用静默失败，故只能在进程内调用一次，
/// 且必须在此处按角色区分（main.rs 不再初始化）。
///
/// 时序约束（ADR-057 决策 11）：本函数必须先于路由装配执行——open 通道的中间件与 handler
/// 都会调 `next_id()`（建影子身份 / 建会话），届时再初始化已经来不及。
fn init_snowflake_per_role(cfg: &AppConfig, command: &Commands) {
    let node_id = offset_node_id(cfg.system.snowflake_node_id, command);
    crate::shared::models::base::init_snowflake(cfg.system.snowflake_machine_id, node_id);
}

/// 按进程角色把配置 `node_id` 折算为实际写入的 `node_id`（纯函数）。
///
/// 抽为独立纯函数的理由：`init_snowflake` 底层是 `OnceLock::set`，进程内只能初始化一次，
/// 单测**无法**调用 [`init_snowflake_per_role`] 去反复验证「三个角色的 node 位两两不等」——
/// 而这条不变量最容易静默退化：把 `OPEN_NODE_OFFSET` 误写成 `WORKER_NODE_OFFSET` 不会有
/// 任何编译错误，既有测试也不会红，后果是 open 与 worker 共用 DB 时产出相同 ID、
/// 落库撞 `chat_messages_pkey`（ADR-050 的真实事故形态）。守门测试见
/// `src/test/unit/snowflake_node.rs`。
///
/// 取 `rem_euclid(32)` 而非 `+`：node 只有 5 位（`0~31`），配置值贴近上界时相加会溢出该位段
/// （ADR-050 负面后果 2），归一化到合法域后结果才是确定的。
pub(crate) fn offset_node_id(base: i32, command: &Commands) -> i32 {
    match command {
        Commands::Worker => (base + WORKER_NODE_OFFSET).rem_euclid(32),
        Commands::OpenGateway => (base + OPEN_NODE_OFFSET).rem_euclid(32),
        // gateway 及其余命令保持配置值，与历史数据一致
        _ => base,
    }
}
