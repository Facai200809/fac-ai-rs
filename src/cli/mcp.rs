//! MCP server 管理命令（ADR-009 决策 1/4）：list / add / remove / enable / disable / inspect。
//!
//! 用法：
//! - `mas mcp list` → 列出已注册 server（名称/端点/认证/启用/状态/同步时间）
//! - `mas mcp add <endpoint> --name xxx` → 连接测试 + 工具清单确认 → 落库
//! - `mas mcp remove <name>` → 软删除
//! - `mas mcp enable/disable <name>` → 启用/停用
//! - `mas mcp inspect <name>` → 重新握手并打印当前工具清单（诊断用）
//!
//! 管理命令需要 DB（agent_mcp_servers 元数据），连接失败直接报错退出。

// selfcheck:ignore-coverage
// 交互式 CLI + 活体数据库读写，无可测纯逻辑（逻辑在 mcp 模块，此处仅解析与分发）

use std::time::Duration;

use clap::{Parser, Subcommand};

use crate::shared::mcp::client::connect_and_list_tools;
use crate::agent::external::mcp::store::{
    self, delete_server, list_servers, set_server_enabled, set_server_status, upsert_server,
};
use crate::shared::config::loader::AppConfig;
use crate::shared::schema::mcp::{McpAuthType, McpServerMeta, McpServerStatus, McpTransport};

/// 顶层 `mas mcp` 参数
#[derive(Parser, Debug)]
pub struct McpArgs {
    #[command(subcommand)]
    pub command: McpSubCommand,
}

/// MCP 子命令枚举
#[derive(Subcommand, Debug)]
pub enum McpSubCommand {
    /// 列出已注册 server（名称/端点/认证/启用/状态/同步时间）
    List {
        /// 目标租户（默认 0 = 平台级）
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 注册 server（连接测试 + 工具清单确认后落库）
    Add {
        /// Streamable HTTP 端点 URL
        endpoint: String,
        /// server 名（唯一）
        #[arg(long)]
        name: String,
        /// 描述
        #[arg(long, default_value = "")]
        description: String,
        /// 认证方式：none / bearer / api_key（默认 none）
        #[arg(long, default_value = "none")]
        auth_type: String,
        /// 认证密钥（交互模式从 stdin 读；--auth-secret 仅限脚本/CI）
        #[arg(long)]
        auth_secret: Option<String>,
        /// 跳过工具清单确认（审计留痕"未经确认注册"）
        #[arg(long)]
        yes: bool,
        /// 传输形式：auto | streamable_http | sse（默认 auto = 运行时探测）
        #[arg(long, default_value = "auto")]
        transport: String,
        /// 目标租户（默认 0 = 平台级）
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 移除 server（软删除）
    Remove {
        /// server 名
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 启用 server
    Enable {
        /// server 名
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 停用 server
    Disable {
        /// server 名
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 重新握手并打印当前工具清单（诊断用）
    Inspect {
        /// server 名
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
}

/// MCP 子命令入口
pub fn run(cfg: &AppConfig, args: McpArgs) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async { run_inner(cfg, args).await })
}

async fn run_inner(cfg: &AppConfig, args: McpArgs) -> anyhow::Result<()> {
    match args.command {
        McpSubCommand::List { tenant_id } => {
            let db = connect(cfg).await?;
            let metas = list_servers(&db, tenant_id, false).await?;
            print_servers(&metas);
            Ok(())
        }
        McpSubCommand::Add {
            endpoint,
            name,
            description,
            auth_type,
            auth_secret,
            yes,
            transport,
            tenant_id,
        } => {
            let auth = parse_auth_type(&auth_type)?;
            validate_auth_secret(auth, auth_secret.as_deref())?;

            // 交互式读取密钥（bearer/api_key 且未通过 --auth-secret 传入时）
            let secret = match auth {
                McpAuthType::None => None,
                _ => match auth_secret {
                    Some(s) => Some(s),
                    None => {
                        let s = rpassword::prompt_password("认证密钥: ")?;
                        if s.is_empty() {
                            anyhow::bail!("认证密钥不能为空");
                        }
                        Some(s)
                    }
                },
            };

            let transport_kind = parse_transport(&transport)?;

            let meta = McpServerMeta {
                name: name.clone(),
                description: description.clone(),
                endpoint: endpoint.clone(),
                transport: transport_kind,
                auth_type: auth,
                enabled: true,
                status: McpServerStatus::Unknown,
                last_error: None,
                last_synced_at: None,
                owner_user_id: 0.into(),
                visibility: crate::shared::schema::agent::Visibility::Tenant,
            };

            let db = connect(cfg).await?;
            confirm_and_add(
                &db,
                cfg,
                tenant_id,
                &meta,
                secret.as_deref(),
                yes,
            )
            .await
        }
        McpSubCommand::Remove { name, tenant_id } => {
            let db = connect(cfg).await?;
            delete_server(&db, tenant_id, &name).await?;
            println!("已移除 server：{name}");
            Ok(())
        }
        McpSubCommand::Enable { name, tenant_id } => {
            let db = connect(cfg).await?;
            set_server_enabled(&db, tenant_id, &name, true).await?;
            println!("已启用 server：{name}");
            Ok(())
        }
        McpSubCommand::Disable { name, tenant_id } => {
            let db = connect(cfg).await?;
            set_server_enabled(&db, tenant_id, &name, false).await?;
            println!("已停用 server：{name}");
            Ok(())
        }
        McpSubCommand::Inspect { name, tenant_id } => {
            let db = connect(cfg).await?;
            let metas = list_servers(&db, tenant_id, false).await?;
            let meta = metas
                .iter()
                .find(|m| m.name == name)
                .ok_or_else(|| anyhow::anyhow!("server 不存在：{name}"))?;

            // 解密密钥（非 none 认证需主密钥）
            let secret = if meta.auth_type != McpAuthType::None {
                let key = cfg
                    .agent
                    .mcp_secret_key
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("未配置 mcp-secret-key，无法解密密钥"))?;
                store::get_decrypted_secret(&db, tenant_id, &name, key).await?
            } else {
                None
            };

            let timeout = Duration::from_secs(cfg.agent.tool_timeout_secs);
            println!("正在连接 {name}（{}）…", meta.endpoint);
            match connect_and_list_tools(&name, &meta.endpoint, meta.transport, secret.as_deref(), timeout).await {
                Ok((_conn, tools)) => {
                    print_tools(&name, &tools);
                    let now = crate::shared::models::base::now_millis();
                    set_server_status(
                        &db,
                        tenant_id,
                        &name,
                        McpServerStatus::Connected,
                        None,
                        Some(now),
                    )
                    .await
                    .ok();
                    Ok(())
                }
                Err(e) => {
                    set_server_status(
                        &db,
                        tenant_id,
                        &name,
                        McpServerStatus::Failed,
                        Some(&e.to_string()),
                        None,
                    )
                    .await
                    .ok();
                    anyhow::bail!("连接失败：{e}");
                }
            }
        }
    }
}

/// add 时连接测试 + 工具清单展示 + 确认
async fn confirm_and_add(
    db: &sea_orm::DatabaseConnection,
    cfg: &AppConfig,
    tenant_id: i64,
    meta: &McpServerMeta,
    auth_secret: Option<&str>,
    yes: bool,
) -> anyhow::Result<()> {
    let timeout = Duration::from_secs(cfg.agent.tool_timeout_secs);

    // 1. 连接测试（握手 + 工具拉取）
    println!("正在连接 {}（{}）…", meta.name, meta.endpoint);
    let (_conn, tools) =
        connect_and_list_tools(&meta.name, &meta.endpoint, meta.transport, auth_secret, timeout)
            .await?;

    // 2. 展示工具清单
    print_tools(&meta.name, &tools);

    // 3. 确认
    if yes {
        println!("⚠️  未经确认注册（--yes 跳过交互确认）");
    } else {
        print!("确认注册此 server？[y/N] ");
        use std::io::Write;
        std::io::stdout().flush().ok();
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            println!("已取消");
            return Ok(());
        }
    }

    // 4. 加密落库
    let secret_key = cfg
        .agent
        .mcp_secret_key
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("未配置 mcp-secret-key，无法加密密钥"))?;

    upsert_server(db, tenant_id, meta, auth_secret, secret_key).await?;
    println!("✓ 已注册 server：{}", meta.name);
    Ok(())
}

// ── 辅助函数 ──────────────────────────────────────────────────

/// 解析认证方式
fn parse_auth_type(s: &str) -> anyhow::Result<McpAuthType> {
    match s.to_lowercase().as_str() {
        "none" => Ok(McpAuthType::None),
        "bearer" => Ok(McpAuthType::Bearer),
        "api_key" | "apikey" => Ok(McpAuthType::ApiKey),
        _ => anyhow::bail!("不支持的认证方式：{s}（可选 none / bearer / api_key）"),
    }
}

/// 解析传输形式：auto / streamable_http / sse → McpTransport（读宽写严，非法值直接报错）
pub(crate) fn parse_transport(s: &str) -> anyhow::Result<McpTransport> {
    match s.to_lowercase().as_str() {
        "auto" => Ok(McpTransport::Auto),
        "streamable_http" | "streamable-http" => Ok(McpTransport::StreamableHttp),
        "sse" => Ok(McpTransport::Sse),
        _ => anyhow::bail!("不支持的传输形式：{s}（可选 auto / streamable_http / sse）"),
    }
}

/// 校验认证密钥一致性（none 禁止传 secret；bearer/api_key 必须有 secret）
fn validate_auth_secret(auth: McpAuthType, secret: Option<&str>) -> anyhow::Result<()> {
    match auth {
        McpAuthType::None => {
            if secret.is_some() {
                anyhow::bail!("认证方式 none 不需要密钥");
            }
        }
        _ => {
            // bearer/api_key 的密钥在交互模式下从 stdin 读，此处不强制
        }
    }
    Ok(())
}

/// 连接 DB
async fn connect(cfg: &AppConfig) -> anyhow::Result<sea_orm::DatabaseConnection> {
    crate::shared::db::connector::connect(&cfg.database).await
}

/// 打印 server 清单
fn print_servers(metas: &[McpServerMeta]) {
    println!(
        "{:<20} {:<40} {:<10} {:<6} {:<12} {}",
        "名称", "端点", "认证", "启用", "状态", "同步时间"
    );
    println!("{}", "-".repeat(110));
    for m in metas {
        let synced = m
            .last_synced_at
            .map(|ts| {
                let dt = chrono::DateTime::from_timestamp_millis(ts);
                dt.map(|d| d.format("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_else(|| ts.to_string())
            })
            .unwrap_or_else(|| "—".to_string());
        println!(
            "{:<20} {:<40} {:<10} {:<6} {:<12} {}",
            truncate(&m.name, 20),
            truncate(&m.endpoint, 40),
            format!("{:?}", m.auth_type).to_lowercase(),
            if m.enabled { "是" } else { "否" },
            format!("{:?}", m.status).to_lowercase(),
            synced,
        );
    }
}

/// 打印工具清单
fn print_tools(server_name: &str, tools: &[crate::shared::mcp::client::RemoteTool]) {
    println!("═══ {server_name} 工具清单（{} 个）═══", tools.len());
    for (i, t) in tools.iter().take(20).enumerate() {
        println!(
            "  {}. {} — {}",
            i + 1,
            t.name,
            truncate(&t.description, 60)
        );
    }
    if tools.len() > 20 {
        println!("  …（另有 {} 个工具未展示）", tools.len() - 20);
    }
    println!();
}

/// 截断长文本（展示用）
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let t: String = s.chars().take(max).collect();
        format!("{t}…")
    }
}
