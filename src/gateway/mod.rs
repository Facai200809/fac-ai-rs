//! Gateway HTTP 服务。
//!
//! ## 目录结构
//!
//! | 子模块 | 职责 |
//! |--------|------|
//! | [`handler`] | 声明式路由框架（Endpoint / Namespace / View）+ 业务 handler（`handler::business`） |
//! | [`error`] | API 统一错误类型 [`error::ApiError`]（gateway 层专用） |
//! | [`router`] | 路由注册：路径映射 + 中间件挂载 |
//! | [`service`] | 业务服务层：参数校验、事务编排、Entity ↔ DTO 转换 |
//! | [`middleware`] | 中间件：认证 / 鉴权 / 日志等 |
//!
//! ## 启动
//!
//! 通过 CLI 子命令触发：`cargo run -- gateway`

use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;

pub mod error;
pub mod handler;
pub mod middleware;
pub mod router;
pub mod service;
pub mod spec_auth;

/// API 统一错误类型 re-export
pub use crate::gateway::error::ApiError;

// ── 应用状态 ──

/// Gateway 共享状态，在 [`run`] 中构造并注入到所有 handler。
///
/// 只放跨请求共享的不可变资源（数据库连接、JWT 配置）。
/// 「当前登录用户」属每请求数据，由 JWT 中间件写入请求扩展，不进 AppState。
#[derive(Clone)]
pub struct AppState {
    pub db: sea_orm::DatabaseConnection,
    /// JWT 签名密钥（来自配置，启动时注入一次）
    pub jwt_secret: String,
    /// JWT 有效期（小时）
    pub jwt_exp_hours: i64,
    /// Redis 连接 URL（SSE bridge 创建 pub/sub 专用连接用）
    pub redis_url: String,
    /// Redis 连接池（取消标志读写 / SSE 桥共用同一 Redis；启动时 create_pool 注入一次，ADR-025）
    pub redis_pool: deadpool_redis::Pool,
    /// 技能根目录（来自配置 agent.skills-dir，upload handler 写入文件用）
    pub skills_dir: String,
    /// 技能导入临时目录（来自配置 agent.skill-import-staging，upload handler 接收 zip 落盘用）
    pub skill_import_staging: String,
    /// MCP 密钥加密主密钥（来自配置 agent.mcp-secret-key，MCP add/inspect 用）
    pub mcp_secret_key: Option<String>,
    /// 工具超时秒数（来自配置 agent.tool-timeout-secs，MCP 连接测试用）
    pub tool_timeout_secs: u64,
    /// workspace 根目录（来自配置 agent.workspace，media 路由按 conversation_id 派生隔离目录）
    pub workspace_root: String,
    /// LLM RSA 公钥 PEM（来自配置 [llm] public-key-pem，gateway 写侧加密 api-key 用，ADR-033「能写不能读」）
    pub llm_pubkey_pem: Option<String>,
}

/// Gateway 服务启动入口。
///
/// 接收已校验的配置 → 连接数据库 → 构建 Router → 启动 axum HTTP 服务，
/// 阻塞运行直到服务停止。
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    let addr = format!("{}:{}", cfg.gateway.host, cfg.gateway.port);
    tracing::info!("Gateway 服务启动，准备监听 http://{addr}");

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let db = connector::connect(&cfg.database).await?;
        let redis_url = cfg.redis.url();
        let redis_pool = crate::shared::redis::connector::create_pool(&cfg.redis)?;
        let state = AppState {
            db,
            jwt_secret: cfg.gateway.jwt_secret.clone(),
            jwt_exp_hours: cfg.gateway.jwt_exp_hours,
            redis_url,
            redis_pool,
            skills_dir: cfg.agent.skills_dir.clone(),
            skill_import_staging: cfg.agent.skill_import_staging.clone(),
            mcp_secret_key: cfg.agent.mcp_secret_key.clone(),
            tool_timeout_secs: cfg.agent.tool_timeout_secs,
            workspace_root: cfg.agent.workspace.clone(),
            llm_pubkey_pem: cfg.llm.as_ref().and_then(|k| k.public_key_pem.clone()),
        };
        let app = crate::gateway::router::build_router(state);

        let listener = tokio::net::TcpListener::bind(&addr).await?;
        tracing::info!("Gateway 已就绪，监听 http://{addr}");
        axum::serve(listener, app).await?;
        Ok(())
    })
}
