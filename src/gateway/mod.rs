//! Gateway HTTP 服务。
//!
//! ## 目录结构
//!
//! | 子模块 | 职责 |
//! |--------|------|
//! | [`handler`] | 声明式路由框架（Endpoint / Namespace / View）+ 业务 handler（`handler::business`） |
//! | [`error`] | API 统一错误类型 [`error::ApiError`]（gateway 层专用） |
//! | [`identity`] | 外部身份解析与影子账号开户（ADR-058，开放通道消费） |
//! | [`key`] | 租户 key 材料生成与校验（ADR-057，开放通道消费） |
//! | [`router`] | 路由注册：路径映射 + 中间件挂载 + 装配参数化 |
//! | [`service`] | 业务服务层：参数校验、事务编排、Entity ↔ DTO 转换 |
//! | [`middleware`] | 中间件：认证 / 鉴权 / 日志等 |
//!
//! ## 启动
//!
//! 两条进程形态（同一二进制，不同子命令）：
//!
//! - `fac gateway`（内网面，全量接口 + JWT）：[`run`]
//! - `fac open-gateway`（公网面，仅 `/open/v1` 开放子集 + 租户 key）：[`run_open`]
//!
//! 两者的差异只有三处，且全在 `AppState` 构造上（见 [`run_open`] 的文档）——
//! 「差异最小化」是设计目标：它保证复用的 handler 在两侧行为一致。

use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;

pub mod error;
pub mod handler;
pub mod identity;
pub mod key;
pub mod middleware;
pub mod router;
pub mod service;
pub mod spec_auth;

/// API 统一错误类型 re-export
pub use crate::gateway::error::ApiError;

// ── 应用状态 ──

/// Gateway 共享状态，在 [`run`] / [`run_open`] 中构造并注入到所有 handler。
///
/// 只放跨请求共享的不可变资源（数据库连接、JWT 配置）。
/// 「当前登录用户」属每请求数据，由认证中间件写入请求扩展，不进 AppState。
#[derive(Clone)]
pub struct AppState {
    pub db: sea_orm::DatabaseConnection,
    /// JWT 签名密钥（来自配置，启动时注入一次）。
    ///
    /// `None` = 本进程不承载 JWT 通道（open 进程，ADR-057 决策 7），
    /// 此时 `jwt_auth` 对一切请求 fail-closed（见 `middleware/jwt.rs`）。
    pub jwt_secret: Option<String>,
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
    /// 外部身份自动开户开关（来自配置 `[open] external-auto-provision`，ADR-058 决策 7）。
    ///
    /// 只有 open 进程为配置值；其余进程恒 `false`——它们不承载开放通道，
    /// 该字段永不被读（`tenant_key_auth` 也不挂）。
    pub external_auto_provision: bool,
    /// 知识库缺省向量维度（来自 `[kb].embedding-dim`；未配置 `[kb]` 段时 1024）。
    /// 知识库未绑定模型库 embedding 模型时，kb.embedding_dim 取此值。
    pub kb_default_dim: u32,
    /// 知识库配置段（ADR-065：hit-test 命中测试 API 构造 KbService 用；
    /// None = 未配置 `[kb]` 段，hit-test 返回配置缺失错误）。
    pub kb_cfg: Option<crate::shared::config::loader::KbConfig>,
}

/// Gateway 服务启动入口（`fac gateway`，内网全量面）。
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
            // 内网面不承载开放通道：该字段无消费点，恒 false
            external_auto_provision: false,
            kb_default_dim: cfg.kb.as_ref().map(|k| k.embedding_dim).unwrap_or(1024),
            kb_cfg: cfg.kb.clone(),
        };
        let app = crate::gateway::router::build_router(state);

        let listener = tokio::net::TcpListener::bind(&addr).await?;
        tracing::info!("Gateway 已就绪，监听 http://{addr}");
        axum::serve(listener, app).await?;
        Ok(())
    })
}

/// 开放网关服务启动入口（`fac open-gateway`，公网面，ADR-057 决策 5 / 7 / 8）。
///
/// 与 [`run`] 的差异**只有三处**，且都在 AppState 构造上：
/// 1. `jwt_secret: None`      —— 决策 7：不持内部签名密钥
/// 2. `mcp_secret_key: None`  —— 决策 7：不持 MCP 加密主密钥
/// 3. `llm_pubkey_pem: None`  —— 决策 7：open 不写 LLM 资源（`/llm` 不在开放子集）
///
/// 其余装配（db / redis / workspace）与 [`run`] 一致——**`workspace_root` 必须保留**
/// （决策 9：与 Worker 共享 workspace 是 `/media` 与 `/upload` 的硬前提）。
///
/// 监听地址取 `[open]` 段（决策 8：open 是唯一公网入口）。
pub fn run_open(cfg: &AppConfig) -> anyhow::Result<()> {
    let open = cfg.open.as_ref().ok_or_else(|| {
        anyhow::anyhow!("open 进程缺少 [open] 配置段（validate_for(OpenGateway) 应已拦截）")
    })?;
    let addr = format!("{}:{}", open.host, open.port);
    let external_auto_provision = open.external_auto_provision;
    tracing::info!(
        "开放网关启动，准备监听 http://{addr}（自动开户：{external_auto_provision}）"
    );

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let db = connector::connect(&cfg.database).await?;
        let redis_url = cfg.redis.url();
        let redis_pool = crate::shared::redis::connector::create_pool(&cfg.redis)?;
        let state = AppState {
            db,
            // 决策 7：open 进程内存中不含内部密钥——类型层为 None，误挂 jwt_auth 也只能全拒
            jwt_secret: None,
            jwt_exp_hours: cfg.gateway.jwt_exp_hours,
            redis_url,
            redis_pool,
            // 决策 7 的取舍（README 偏差表 #1）：路径类字段是功能面而非密钥面，
            // open 不挂技能路由，这两个字段永不被读，故保持 String 不做类型化。
            skills_dir: cfg.agent.skills_dir.clone(),
            skill_import_staging: cfg.agent.skill_import_staging.clone(),
            mcp_secret_key: None,
            tool_timeout_secs: cfg.agent.tool_timeout_secs,
            workspace_root: cfg.agent.workspace.clone(),
            llm_pubkey_pem: None,
            external_auto_provision,
            // open 面不挂知识库管理路由，该字段不被读，给安全缺省值
            kb_default_dim: 1024,
            // open 面不挂 /kb 路由，hit-test 不暴露
            kb_cfg: None,
        };
        let app = crate::gateway::router::build_open_router(state);

        let listener = tokio::net::TcpListener::bind(&addr).await?;
        tracing::info!("开放网关已就绪，监听 http://{addr}（仅 /open/v1 开放子集）");
        axum::serve(listener, app).await?;
        Ok(())
    })
}

