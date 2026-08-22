//! MCP 扩展层——首 turn 从 DB 拉取启用 server 并注册工具（ADR-009）。
//!
//! 模块组成：
//! - [`store`]：agent_mcp_servers 高层 CRUD（管理路径专用）
//! - [`client`]：rmcp Streamable HTTP 客户端封装（握手 + 工具拉取）
//! - [`tool`]：McpTool 适配器（实现 Tool trait）
//! - `mod`（本文件）：装配入口 `load_and_register`

pub mod client;
pub mod store;
pub mod tool;

use std::sync::Arc;
use std::time::Duration;

use sea_orm::DatabaseConnection;

use crate::agent::external::mcp::client::connect_and_list_tools;
use crate::agent::external::mcp::tool::McpTool;
use crate::agent::tool::ToolRegistry;
use crate::shared::schema::mcp::{McpAuthType, McpServerStatus};

// ── 运行时配置 ────────────────────────────────────────────────

/// MCP 运行时装配参数（LoopEngine 从 AppConfig 复制标量，不持引用——生命周期安全）
#[derive(Debug, Clone)]
pub struct McpRuntimeConfig {
    /// 单会话装配上限（0 = 不限制）
    pub max_servers: usize,
    /// 单次握手/工具调用超时（秒，复用 tool-timeout-secs）
    pub timeout_secs: u64,
    /// AES-256-GCM 主密钥（hex 32 字节；None = 无密钥配置，加密型 server 无法解密）
    pub secret_key: Option<String>,
}

// ── 装配入口 ──────────────────────────────────────────────────

/// 首 turn 装配：查询启用 server → 逐个握手 → 注册 McpTool → 回写状态
///
/// - `registry`：目标注册表（LoopEngine 首 turn 调用时传入）
/// - `db`：持久化模式连接（纯内存模式不调用本函数）
/// - 单 server 失败：warn + 跳过 + set_server_status(failed, reason)，不向上传播
/// - 返回注册的工具总数（日志用）
pub async fn load_and_register(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    tenant_id: i64,
    cfg: &McpRuntimeConfig,
) -> anyhow::Result<usize> {
    // 1. 查询启用的 server 元数据
    let servers = store::list_servers(db, tenant_id, true).await?;

    // 2. 截断（防注册表膨胀与握手风暴）
    let servers = if cfg.max_servers > 0 && servers.len() > cfg.max_servers {
        tracing::warn!(
            total = servers.len(),
            limit = cfg.max_servers,
            "MCP server 数超限，截断"
        );
        &servers[..cfg.max_servers]
    } else {
        &servers[..]
    };

    let mut total_registered = 0usize;
    for meta in servers {
        total_registered += assemble_one(registry, db, meta, cfg, tenant_id).await;
    }
    Ok(total_registered)
}

/// 绑定集装配：仅装配 agent 绑定（resolve_def 已给出）的 server 清单
///
/// - 复用 `assemble_one`（解密 + 握手 + 注册 + 状态回写），与 tenant 全量入口共享单点失败语义；
/// - `bound` 由 `resolve_def().mcps` 提供（已按绑定表还原，含端点/transport/认证类型），
///   绑定在管理路径已强校验"仅本租户 + 拒绝 Global"，此处无需再按 tenant 过滤；
/// - 保留 tenant 全量入口 `load_and_register` 供无 agent 绑定（`conversation.agent_id` 为空的存量会话）使用。
pub async fn load_and_register_for_agent(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    cfg: &McpRuntimeConfig,
    tenant_id: i64,
    bound: &[crate::shared::schema::mcp::McpServerMeta],
) -> anyhow::Result<usize> {
    let servers = if cfg.max_servers > 0 && bound.len() > cfg.max_servers {
        tracing::warn!(total = bound.len(), limit = cfg.max_servers, "MCP server 数超限，截断");
        &bound[..cfg.max_servers]
    } else {
        &bound[..]
    };
    let mut total = 0usize;
    for meta in servers {
        // 绑定在管理路径已保证"仅本租户"，store 回写按 (tenant_id, name) 定位
        total += assemble_one(registry, db, meta, cfg, tenant_id).await;
    }
    Ok(total)
}

/// 单个 server 装配（解密密钥 → 握手 + 注册 → 回写状态），单点失败不向上传播
///
/// `load_and_register` 与 `load_and_register_for_agent` 共用，避免两套平行逻辑（复用铁律）。
/// 返回注册的工具数（失败或跳过返回 0）。
async fn assemble_one(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    meta: &crate::shared::schema::mcp::McpServerMeta,
    cfg: &McpRuntimeConfig,
    tenant_id: i64,
) -> usize {
    let timeout = Duration::from_secs(cfg.timeout_secs);

    // 解密密钥（None = 无认证 / 无密钥配置）
    let secret = if meta.auth_type != McpAuthType::None {
        match &cfg.secret_key {
            Some(key) => match store::get_decrypted_secret(db, tenant_id, &meta.name, key).await {
                Ok(Some(s)) => Some(s),
                Ok(None) => {
                    tracing::warn!(server = %meta.name, "MCP server 配置了认证但无密钥，跳过");
                    store::set_server_status(
                        db,
                        tenant_id,
                        &meta.name,
                        McpServerStatus::Failed,
                        Some("配置了认证但无密钥"),
                        None,
                    )
                    .await
                    .ok();
                    return 0;
                }
                Err(e) => {
                    tracing::warn!(server = %meta.name, error = %e, "MCP server 密钥解密失败，跳过");
                    store::set_server_status(
                        db,
                        tenant_id,
                        &meta.name,
                        McpServerStatus::Failed,
                        Some(&format!("密钥解密失败：{e}")),
                        None,
                    )
                    .await
                    .ok();
                    return 0;
                }
            },
            None => {
                tracing::warn!(server = %meta.name, "MCP server 配置了认证但未配置 mcp-secret-key，跳过");
                store::set_server_status(
                    db,
                    tenant_id,
                    &meta.name,
                    McpServerStatus::Failed,
                    Some("未配置 mcp-secret-key"),
                    None,
                )
                .await
                .ok();
                return 0;
            }
        }
    } else {
        None
    };

    // 装配单 server
    match assemble_server(registry, meta, secret, timeout).await {
        Ok(count) => {
            let now = crate::shared::models::base::now_millis();
            store::set_server_status(
                db,
                tenant_id,
                &meta.name,
                McpServerStatus::Connected,
                None,
                Some(now),
            )
            .await
            .ok();
            count
        }
        Err(e) => {
            tracing::warn!(
                server = %meta.name,
                endpoint = %meta.endpoint,
                error = %e,
                "MCP server 装配失败，跳过"
            );
            store::set_server_status(
                db,
                tenant_id,
                &meta.name,
                McpServerStatus::Failed,
                Some(&e.to_string()),
                None,
            )
            .await
            .ok();
            0
        }
    }
}

/// 单 server 装配（握手 + 工具拉取 + 注册）
///
/// 成功返回注册的工具数；失败返回 Err（调用方捕获并回写状态）。
async fn assemble_server(
    registry: &ToolRegistry,
    meta: &crate::shared::schema::mcp::McpServerMeta,
    secret: Option<String>,
    timeout: Duration,
) -> anyhow::Result<usize> {
    // 构造 auth_header（rmcp 自动添加 Bearer 前缀）
    let auth_header = secret.as_deref();

    // 握手 + 拉取工具清单
    let (connection, remote_tools) =
        connect_and_list_tools(&meta.name, &meta.endpoint, auth_header, timeout).await?;

    // 共享连接（Arc：同 server 多工具复用）
    let connection = Arc::new(connection);

    // 逐工具注册（命名空间前缀 mcp__{server}__{tool}，plan 01 §2.3）
    let count = remote_tools.len();
    for remote in remote_tools {
        let tool = McpTool::new(&meta.name, &remote, Arc::clone(&connection), timeout);
        registry.register(Arc::new(tool));
    }

    tracing::info!(
        server = %meta.name,
        tool_count = count,
        "MCP server 工具注册完成"
    );

    Ok(count)
}
