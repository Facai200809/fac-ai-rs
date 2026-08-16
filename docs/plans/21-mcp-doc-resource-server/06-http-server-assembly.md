# 步骤 6：Streamable HTTP 服务装配与启动

> 文件：`src/mcp_server/mod.rs`（填充 run 实现）、`src/test/integration/mcp_doc_smoke.rs`（新增，可选冒烟）
> 依赖：[步骤 5](./05-mcp-handler-tools.md)（DocMcpHandler）

---

## 目标

把步骤 5 的 `DocMcpHandler` 装配为 rmcp `StreamableHttpService`（tower Service），挂载到 axum Router 的 `/mcp` 路径并监听 `[doc-mcp]` 配置的 host:port；补齐 `mcp_server::run` 的完整启动流程（加载 spec → 建索引 → 起服务），阻塞直至退出。仅 Streamable HTTP 单传输，与 ADR-009 / ADR-029 一致。

---

## 模块结构

```
src/mcp_server/
└── mod.rs              ← run()：spec 加载 → 索引构建 → handler → axum serve（本次填充完整）
                        ← + is_loopback_host（host 回环判定纯函数，承载安全基线）
src/test/unit/mcp_doc/
└── host_policy.rs      ← 新增：is_loopback_host 单测（127.0.0.1/::1/localhost 回环；
                          0.0.0.0/::/具体内网 IP 非回环；空串/畸形 host 归入非回环保守处理）
src/test/integration/
├── mod.rs              ← +pub mod mcp_doc_smoke;（可选）
└── mcp_doc_smoke.rs    ← 进程内起服务 + rmcp client 冒烟（4 工具各调一次）
```

---

## 核心定义

### mcp_server/mod.rs：完整启动流程

```rust
use std::sync::Arc;
use std::time::Duration;

use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};

use crate::shared::config::loader::{AppConfig, DocMcpConfig};

/// doc-mcp-server 启动入口（cli::doc_mcp_server 转发）。
///
/// 流程：取 [doc-mcp] 配置（缺省回退默认值）→ load_spec 加载解析 openapi.yaml
/// （失败报错退出并提示先执行 `fac gen-doc`）→ 构建 EndpointIndex / SchemaResolver
/// → 装配 rmcp StreamableHttpService → axum 监听启动（阻塞）。
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    let doc_cfg = cfg.doc_mcp.clone().unwrap_or_default();

    // 1. 加载并解析 spec（硬错误：缺失 / 解析失败直接退出）
    let spec = crate::mcp_server::spec::loader::load_spec(&doc_cfg.openapi_path)?;

    // 2. 构建只读查询索引
    let index = Arc::new(crate::mcp_server::spec::index::EndpointIndex::build(&spec));
    let resolver = Arc::new(crate::mcp_server::spec::schema_query::SchemaResolver::new(&spec));
    let meta = Arc::new(crate::mcp_server::handler::ServerMeta::from_spec(&spec));

    // 3. 装配 rmcp handler（service_factory 每次请求 clone 一份 handler）
    let handler = crate::mcp_server::handler::DocMcpHandler::new(index, resolver, meta);
    let mut server_config = StreamableHttpServerConfig {
        // 简单请求-响应（如工具调用）优先 application/json 响应，减少 SSE 往返
        json_response: true,
        ..Default::default()
    };
    // 内网接入（用户已确认方案 B）：host 非回环时自动放开 Host 校验。
    // 回环 host（127.0.0.1 / ::1 / localhost）保持 rmcp 默认 allowed_hosts 校验
    // （ADR-029 决策 5 安全基线：默认仅本机监听）；非回环 host（0.0.0.0 / :: / 具体
    // 内网 IP）自动 disable_allowed_hosts()——只改 host 即达内网接入，配置面零新增。
    if !is_loopback_host(&doc_cfg.host) {
        server_config = server_config.disable_allowed_hosts();
    }
    let service: StreamableHttpService<_, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(handler.clone()),
        Default::default(),
        server_config,
    );

    // 4. 挂载到 axum（端点路径固定 /mcp，客户端按完整 URL 接入）
    let app = axum::Router::new().nest_service("/mcp", service);

    // 5. 监听并启动
    let addr = format!("{}:{}", doc_cfg.host, doc_cfg.port);
    let listener = tokio::net::TcpListener::bind(&addr).await
        .map_err(|e| anyhow::anyhow!("绑定 {} 失败：{e}", addr))?;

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

impl DocMcpHandler { /* ServerMeta::from_spec 由步骤 5 补充实现 */ }
```

### config 默认值回退（步骤 1 已定义）

```rust
// cfg.doc_mcp 为 None 时按默认值：127.0.0.1:8081，openapi-path = "openapi.yaml"
let doc_cfg = cfg.doc_mcp.clone().unwrap_or_default();
```

### 冒烟测试（src/test/integration/mcp_doc_smoke.rs）

> 参考 rmcp 官方测试用例模式（`tests/test_streamable_http_json_response.rs`）：进程内起 axum + service，用 rmcp `StreamableHttpClientTransport` 直连。

```rust
/// 进程内冒烟：起服务 → rmcp client 握手 → 4 个工具各调用一次 → 断言返回结构。
///
/// 不依赖真实 openapi.yaml：用构造的最小 SpecDoc（1 个端点 + 1 个 schema）驱动。
/// 用例标记 #[ignore]（需网络栈，随 CI 按需启用）。
async fn doc_mcp_smoke() { { ... } }
```

---

## 调用关系

```
cargo run -- doc-mcp-server
  └─ cli::doc_mcp_server::run(cfg)
       └─ mcp_server::run(cfg)
            ├─ DocMcpConfig（缺省回退）
            ├─ spec::loader::load_spec(openapi_path)      ← 失败 → 报错退出（提示 fac gen-doc）
            ├─ EndpointIndex::build(&spec)
            ├─ SchemaResolver::new(&spec)
            ├─ DocMcpHandler::new(index, resolver, meta)
            ├─ StreamableHttpService::new(factory, LocalSessionManager, config)
            ├─ axum::Router.nest_service("/mcp", service)
            └─ axum::serve(listener)                      ← 阻塞
                 └─ MCP 客户端 → POST /mcp（initialize / tools/list / tools/call）
```

---

## 设计要点

1. **挂载方式直接复用 rmcp 官方测试模式**：`axum::Router::new().nest_service("/mcp", service)`（rmcp 3.1.2 自带测试即此写法，axum 0.8 兼容已验证）。`StreamableHttpService` 实现 `tower::Service`（`Error = Infallible`），axum `nest_service` 直接接受，无需自写 axum handler 适配层——这是「复用优先」的典型：rmcp 已封装 Streamable HTTP 协议的 POST / SSE 语义，我们只挂载不重造。

2. **端点路径固定 `/mcp`，客户端按完整 URL 接入**：MCP Streamable HTTP 的端点 URL 由客户端显式配置（`fac mcp add http://127.0.0.1:8081/mcp`），路径本身不构成约束；固定 `/mcp` 让文档 / 配置示例可预期。默认 127.0.0.1 对齐 ADR-029 决策 5 安全基线。

   > ✅ **内网接入机制（用户已确认方案 B，review-plan 定稿）**：rmcp 3.1.2 `StreamableHttpServerConfig` 默认
   > `allowed_hosts = ["localhost", "127.0.0.1", "::1"]`（已实测，tower.rs 默认值），Host 头不在列表的请求
   > 直接 403（防 DNS rebinding），**仅把 `host` 改为 `0.0.0.0` 并不能让内网客户端接入**。用户选择方案 B：
   > **host 非回环时自动放开 Host 校验**——回环 host（`127.0.0.1` / `::1` / `localhost`）保持默认校验（安全
   > 基线不变）；非回环 host（`0.0.0.0` / `::` / 具体内网 IP）在装配时条件调用 `disable_allowed_hosts()`
   > （清空 allowed_hosts 后 rmcp `host_is_allowed` 空表即全放行，已核实）。只改 host 即达内网接入，
   > 配置面零新增，符合计划原承诺与开发工具定位（服务仅暴露契约、无业务数据与密钥，风险可控）。
   > 判定逻辑收敛为 `is_loopback_host(host)` 纯函数（单测见 `src/test/unit/mcp_doc/host_policy.rs`），
   > 不新增 `allowed-hosts` 配置项。

3. **`json_response: true` 减少 SSE 往返**：rmcp 3.1.2 支持对简单请求-响应（工具调用）优先回 `application/json`，仅在需要流式时才回 SSE；对文档查询这种一问一答场景显著降低客户端实现复杂度与延迟。

4. **`service_factory` 闭包每请求 clone handler**：`StreamableHttpService::new` 的工厂签名是 `Fn() -> Result<S, io::Error>`（而非直接持有 S），handler 需 `Clone`（字段全为 `Arc`，clone 零成本）；并发请求各自持有 handler，互不干扰，符合多客户端共享（ADR-009 理由 3）。

5. **spec 加载失败在启动期硬失败**：文件缺失 / 解析失败 → `anyhow` 报错 + 明确提示「先执行 `fac gen-doc`」后退出（ADR-029 负面后果缓解），绝不带残缺索引启动；启动日志输出端点数与 spec 路径，便于确认加载的是哪份契约。

6. **冒烟测试进程内起服务**：不依赖真实 openapi.yaml（用构造的最小 SpecDoc），不依赖外部进程；rmcp client 与 server 同进程经本地 TCP 通信，可在 CI 稳定复现「客户端能握手、能调 4 工具」的端到端链路。测试归口 `src/test/integration/`，`#[ignore]` 标注避免拖慢常规 `cargo test --lib`。
