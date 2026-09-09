//! MCP 扩展层——首 turn 从 DB 拉取启用 server 并注册工具（ADR-009 / ADR-041 多传输）。
//!
//! 模块组成：
//! - [`store`]：agent_mcp_servers 高层 CRUD（管理路径专用）
//! - [`tool`]：McpTool 适配器（实现 Tool trait）
//! - `mod`（本文件）：装配入口 `load_and_register`（并发 + 退避重试 + 超时分层）
//!
//! 统一连接入口 `connect_and_list_tools` / 多传输实现下沉至 `shared::mcp`（ADR-041 单一入口，
//! agent 运行时、gateway 管理面、cli 共用），此处仅保留装配与工具适配。

pub mod store;
pub mod tool;

use std::sync::Arc;
use std::time::Duration;

use sea_orm::DatabaseConnection;

use crate::agent::external::mcp::tool::McpTool;
use crate::agent::tool::ToolRegistry;
use crate::shared::mcp::client::connect_and_list_tools;
use crate::shared::mcp::transport::probe::McpConnectError;
use crate::shared::schema::mcp::{McpAuthType, McpServerMeta, McpServerStatus};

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
    /// 装配并发度（同时握手上限；1 = 串行回退；默认 4）
    pub assemble_concurrency: usize,
    /// 瞬时错误最大重试次数（默认 2，即最多 2 次额外重试）
    pub connect_max_retries: u32,
    /// 退避基间隔（毫秒，默认 200，指数 `base << attempt`）
    pub connect_retry_backoff_ms: u64,
}

// ── 装配入口 ──────────────────────────────────────────────────

/// 首 turn 装配：查询启用 server → 并发握手 → 注册 McpTool → 回写状态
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
    // 2. 并发装配
    assemble_parallel(registry, db, tenant_id, cfg, &servers).await
}

/// 绑定集装配：仅装配 agent 绑定（resolve_def 已给出）的 server 清单
///
/// - 复用 `assemble_parallel` / `assemble_one`（解密 + 握手 + 注册 + 状态回写），
///   与 tenant 全量入口共享单点失败语义；
/// - `bound` 由 `resolve_def().mcps` 提供（已按绑定表还原，含端点/transport/认证类型），
///   绑定在管理路径已强校验"仅本租户 + 拒绝 Global"，此处无需再按 tenant 过滤；
/// - 保留 tenant 全量入口 `load_and_register` 供无 agent 绑定（`conversation.agent_id` 为空的存量会话）使用。
pub async fn load_and_register_for_agent(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    cfg: &McpRuntimeConfig,
    tenant_id: i64,
    bound: &[McpServerMeta],
) -> anyhow::Result<usize> {
    assemble_parallel(registry, db, tenant_id, cfg, bound).await
}

/// 并发装配：先按 max_servers 截断，再 Semaphore 限并发 join_all
async fn assemble_parallel(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    tenant_id: i64,
    cfg: &McpRuntimeConfig,
    servers: &[McpServerMeta],
) -> anyhow::Result<usize> {
    // 截断（防注册表膨胀与握手风暴）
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

    let concurrency = if cfg.assemble_concurrency == 0 {
        1
    } else {
        cfg.assemble_concurrency
    };
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency));

    let tasks = servers.iter().map(|meta| {
        let sem = sem.clone();
        async move {
            // 不会因关闭而失败；unwrap_or 兜底把 permit 当作瞬时获取失败（实际不可达）
            let _permit = sem.acquire().await.unwrap_or_else(|_| unreachable!());
            assemble_one(registry, db, meta, cfg, tenant_id).await
        }
    });
    let counts = futures::future::join_all(tasks).await;
    Ok(counts.into_iter().sum())
}

/// 单个 server 装配（解密密钥一次 → 握手段退避重试 → 回写状态），单点失败不向上传播
async fn assemble_one(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    meta: &McpServerMeta,
    cfg: &McpRuntimeConfig,
    tenant_id: i64,
) -> usize {
    let timeout = Duration::from_secs(cfg.timeout_secs);

    // 解密密钥（None = 无认证 / 无密钥配置）。
    // 解密是确定性操作，前置且只做一次；重试循环只包握手段，不重解密。
    let secret = if meta.auth_type == McpAuthType::None {
        None
    } else {
        match decrypt_secret(db, tenant_id, meta, cfg).await {
            Some(s) => Some(s),
            None => return 0, // 失败路径已在 decrypt_secret 内回写 Failed
        }
    };

    // 握手段退避重试（is_retryable 瞬时错误重试，确定性错误立即失败）
    match retry_assemble_server(registry, meta, secret.as_deref(), timeout, cfg).await {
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
                hint = e.hint(),
                "MCP server 装配失败，跳过"
            );
            store::set_server_status(
                db,
                tenant_id,
                &meta.name,
                McpServerStatus::Failed,
                Some(&format!("{e}；{hint}", hint = e.hint())),
                None,
            )
            .await
            .ok();
            0
        }
    }
}

/// 解密认证密钥（确定性失败直接回写 Failed 并返回 None，不重试）
async fn decrypt_secret(
    db: &DatabaseConnection,
    tenant_id: i64,
    meta: &McpServerMeta,
    cfg: &McpRuntimeConfig,
) -> Option<String> {
    let key = match &cfg.secret_key {
        Some(k) => k,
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
            return None;
        }
    };

    match store::get_decrypted_secret(db, tenant_id, &meta.name, key).await {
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
            None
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
            None
        }
    }
}

/// 握手段退避重试：仅瞬时错误（is_retryable）重试，确定性错误立即返回
async fn retry_assemble_server(
    registry: &ToolRegistry,
    meta: &McpServerMeta,
    auth_header: Option<&str>,
    timeout: Duration,
    cfg: &McpRuntimeConfig,
) -> Result<usize, McpConnectError> {
    let mut attempt = 0u32;
    loop {
        match assemble_server(registry, meta, auth_header, timeout).await {
            Ok(count) => return Ok(count),
            Err(e) if e.is_retryable() && attempt < cfg.connect_max_retries => {
                let base = if cfg.connect_retry_backoff_ms == 0 {
                    200
                } else {
                    cfg.connect_retry_backoff_ms
                };
                let backoff = (base << attempt) as u64 + jitter_ms();
                tracing::debug!(
                    server = %meta.name,
                    attempt,
                    backoff_ms = backoff,
                    "MCP server 瞬时错误，退避重试"
                );
                tokio::time::sleep(Duration::from_millis(backoff)).await;
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

/// 退避 jitter（0..=50 毫秒），拍平成重试风暴
pub(crate) fn jitter_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    (now % 51) as u64
}

/// 单 server 装配（握手 + 工具拉取 + 注册），返回 McpConnectError
async fn assemble_server(
    registry: &ToolRegistry,
    meta: &McpServerMeta,
    auth_header: Option<&str>,
    timeout: Duration,
) -> Result<usize, McpConnectError> {
    // 握手 + 拉取（传入 meta.transport 三态分派）
    let (connection, remote_tools) =
        connect_and_list_tools(&meta.name, &meta.endpoint, meta.transport, auth_header, timeout).await?;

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
