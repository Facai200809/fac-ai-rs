//! Doc MCP 服务（ADR-029）：以 openapi.yaml 为真相源，向 MCP 客户端提供
//! gateway 接口查询与 schema 查询工具（Streamable HTTP，独立进程，零 DB 依赖）。
//!
//! 模块依赖方向：`mcp_server → shared(config)`，不引用 gateway / agent / worker。
//! 接口变更流程 = 重新 `fac gen-doc` → 重启服务，本模块代码零改动（一次编写）。

use std::sync::Arc;

use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};

use crate::shared::config::loader::{AppConfig, DocMcpConfig};

pub mod dto;
pub mod handler;
pub mod spec;

/// doc-mcp-server 启动入口（由 cli::doc_mcp_server 调用）。
///
/// 流程：取 [doc-mcp] 配置（缺省回退默认值）→ load_spec 加载解析 openapi.yaml
/// （失败报错退出并提示先执行 `fac gen-doc`）→ 构建 EndpointIndex / SchemaResolver
/// → 装配 rmcp StreamableHttpService → axum 监听启动（阻塞）。
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    let doc_cfg = cfg.doc_mcp.clone().unwrap_or_default();
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run_async(&doc_cfg))
}

/// run 的异步主体（独立函数便于将来集成测试直接驱动）
async fn run_async(doc_cfg: &DocMcpConfig) -> anyhow::Result<()> {
    // 1. 加载并解析 spec（硬错误：缺失 / 解析失败直接退出，不静默降级）
    let spec = crate::mcp_server::spec::loader::load_spec(&doc_cfg.openapi_path)?;

    // 2. 构建只读查询索引（解析一次后不可变，Arc 共享）
    let index = Arc::new(crate::mcp_server::spec::index::EndpointIndex::build(&spec));
    let resolver = Arc::new(crate::mcp_server::spec::schema_query::SchemaResolver::new(
        &spec,
    ));
    let meta = Arc::new(crate::mcp_server::handler::ServerMeta::from_spec(&spec));

    // 3. 装配 rmcp handler（service_factory 每次请求 clone 一份 handler）
    let handler = crate::mcp_server::handler::DocMcpHandler::new(index, resolver, meta);
    // 简单请求-响应（如工具调用）优先 application/json 响应，减少 SSE 往返
    let mut server_config = StreamableHttpServerConfig::default().with_json_response(true);
    // 内网接入（用户已确认方案 B）：host 非回环时自动放开 Host 校验。
    // 回环 host（127.0.0.1 / ::1 / localhost）保持 rmcp 默认 allowed_hosts 校验
    // （ADR-029 决策 5 安全基线：默认仅本机监听）；非回环 host（0.0.0.0 / :: / 具体
    // 内网 IP）自动 disable_allowed_hosts()——只改 host 即达内网接入，配置面零新增。
    if !is_loopback_host(&doc_cfg.host) {
        server_config = server_config.disable_allowed_hosts();
    }
    let service: StreamableHttpService<_, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(handler.clone()),
        Arc::new(LocalSessionManager::default()),
        server_config,
    );

    // 4. 挂载到 axum（端点路径固定 /mcp，客户端按完整 URL 接入）
    let app = axum::Router::new().nest_service("/mcp", service);

    // 5. 监听并启动（阻塞直至退出）
    let addr = format!("{}:{}", doc_cfg.host, doc_cfg.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| anyhow::anyhow!("绑定 {addr} 失败：{e}"))?;

    tracing::info!(
        address = %addr,
        spec = %doc_cfg.openapi_path,
        endpoints = %spec.endpoints.len(),
        "Doc MCP 服务已启动：http://{addr}/mcp（Streamable HTTP）"
    );

    axum::serve(listener, app).await?;
    Ok(())
}

/// host 是否为回环地址（用户已确认方案 B 的判定基准）。
///
/// - 回环（"127.0.0.1" / "::1" / "localhost"）→ 保持 rmcp 默认 allowed_hosts 校验；
/// - 非回环（"0.0.0.0" / "::" / 具体内网 IP）→ 自动放开 Host 校验（disable_allowed_hosts）。
/// 空串 / 未知 host 值按**非回环**处理（保守：显式配了非回环地址才需要放开，配置错误时宁可
/// 保持服务可用并在启动日志中体现监听地址，交由人工确认；安全基线的「默认仅本机」由
/// Default host=127.0.0.1 保证，与校验开关联动不冲突）。
pub fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "::1" | "localhost")
}
