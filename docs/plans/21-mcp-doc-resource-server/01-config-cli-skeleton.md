# 步骤 1：配置、CLI 子命令与模块骨架

> 文件：`Cargo.toml`、`src/shared/config/loader.rs`、`src/shared/config/config.example.toml`、`src/cli/mod.rs`、`src/cli/doc_mcp_server.rs`（新增）、`src/lib.rs`、`src/mcp_server/mod.rs`（新增）、`ARCHITECTURE.md`
> 依赖：无（基础设施先行）

---

## 目标

为 doc MCP 服务铺好地基：启用 rmcp 服务端 feature、新增可选 `[doc-mcp]` 配置段（缺省回退默认值，保证存量 config.toml 不破坏）、注册 `doc-mcp-server` CLI 子命令、登记 `mcp_server` 应用层模块（lib.rs + ARCHITECTURE.md），并给出 `mcp_server::run` 的骨架签名。

---

## 模块结构

```
Cargo.toml                            ← rmcp features += "transport-streamable-http-server"
src/shared/config/
├── loader.rs                         ← +DocMcpConfig（Option 字段 + Default + 校验兼容）
└── config.example.toml               ← +[doc-mcp] 段示例
src/cli/
├── mod.rs                            ← +DocMcpServer 子命令
└── doc_mcp_server.rs                 ← 新增：转发 mcp_server::run
src/
├── lib.rs                            ← +pub mod mcp_server;
└── mcp_server/
    └── mod.rs                        ← 新增：模块注释 + run() 骨架
ARCHITECTURE.md                       ← §2 应用层表 + §3.1 白名单 + §5 变更登记
```

---

## 核心定义

### Cargo.toml

```toml
# rmcp：client（已有）+ server（default 已含 server，但显式声明便于自检）+ streamable http server 传输
rmcp = { version = "3.1.2", features = [
    "client",
    "transport-streamable-http-client-reqwest",
    "transport-streamable-http-server",   # ← 新增
] }
```

> 说明：不设 `default-features = false`，default（`base64` / `macros` / `server`）保持启用——`server` 与 `#[tool]` 宏（`macros`）正是本步骤依赖项。

### shared/config/loader.rs

```rust
/// Doc MCP 服务配置（ADR-029：独立应用层服务，默认本机监听）
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct DocMcpConfig {
    /// 监听地址（默认 127.0.0.1，仅本机）。
    /// 内网 / 公网接入时改为 0.0.0.0 / :: / 具体内网 IP——host 非回环时服务自动放开
    /// rmcp Host 校验（用户已确认方案 B，见步骤 6 设计要点 2），只改 host 即达内网接入。
    pub host: String,
    /// 监听端口（默认 8081，避开 gateway 8080）
    pub port: u16,
    /// openapi.yaml 路径（相对进程 cwd，与 fac gen-doc 默认输出一致）
    #[serde(rename = "openapi-path", default = "default_openapi_path")]
    pub openapi_path: String,
}

impl Default for DocMcpConfig {
    fn default() -> Self { ... }   // host "127.0.0.1", port 8081, openapi_path "openapi.yaml"
}

fn default_openapi_path() -> String { "openapi.yaml".to_string() }
```

AppConfig 中新增（**可选段**，存量配置不破坏）：

```rust
pub struct AppConfig {
    // ...既有字段
    /// doc MCP 服务配置（缺省 None，doc-mcp-server 子命令按默认值启动）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_mcp: Option<DocMcpConfig>,
}
```

`collect_errors` 兼容性：`skip_serializing_if` 使 None 时不进入校验遍历；Some 时 host / port 走通用非空 / 非零校验（`openapi-path` 有 default 恒非空，无需加入 `EXEMPT_FIELDS`）。

### config.example.toml

```toml
# ── Doc MCP 服务（ADR-029：gateway 接口文档 MCP，读取 openapi.yaml，无需数据库）──
# 缺省不配置时按默认值启动：127.0.0.1:8081，openapi-path = "openapi.yaml"
# [doc-mcp]
# host = "127.0.0.1"
# port = 8081
# openapi-path = "openapi.yaml"
```

### src/cli/mod.rs

```rust
/// 启动 Doc MCP 服务（gateway 接口文档 MCP，ADR-029）
DocMcpServer,
// match 分支：
Commands::DocMcpServer => doc_mcp_server::run(&cfg),
```

### src/cli/doc_mcp_server.rs（新增）

```rust
// selfcheck:ignore-coverage
// 纯 clap 转发层，无可测业务逻辑（与 cli/gateway.rs 一致）

use crate::shared::config::loader::AppConfig;

/// doc-mcp-server 子命令入口：转发到 mcp_server 应用层模块
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    crate::mcp_server::run(cfg)
}
```

### src/lib.rs

```rust
pub mod mcp_server;   // 新增（应用层）
```

### src/mcp_server/mod.rs（骨架）

```rust
//! Doc MCP 服务（ADR-029）：以 openapi.yaml 为真相源，向 MCP 客户端提供
//! gateway 接口查询与 schema 查询工具（Streamable HTTP，独立进程，零 DB 依赖）。

use crate::shared::config::loader::AppConfig;

/// doc-mcp-server 启动入口（由 cli::doc_mcp_server 调用）。
///
/// 流程：取 [doc-mcp] 配置（缺省回退默认值）→ 加载解析 openapi.yaml →
/// 装配查询索引 → 启动 Streamable HTTP MCP 服务（阻塞直至退出）。
pub fn run(cfg: &AppConfig) -> anyhow::Result<()> {
    // 步骤 2~6 填充：DocMcpConfig::from_app_config(cfg) → spec::loader::load →
    // index::build → handler 装配 → axum serve
    { ... }
}
```

### ARCHITECTURE.md 登记

- §2 应用层表新增行：`mcp_server/` | 职责：MCP Doc Resource Server——读取 openapi.yaml 提供 gateway 接口 / schema 查询工具（Streamable HTTP，零 DB 依赖） | 允许依赖：`shared`（config）
- §2 入口层表 `cli/` 行「允许依赖」列补充 `mcp_server`（`cli/doc_mcp_server.rs` 转发 `crate::mcp_server::run`，与 gateway/worker 同形态）
- §3.1 白名单新增：`cli → mcp_server`；`mcp_server → shared(config)`
- §5 变更记录新增条目：2026-08-16 登记 mcp_server 模块（ADR-029）

---

## 调用关系

```
main.rs
  └─ cli::run(cfg)
       └─ Commands::DocMcpServer
            └─ cli::doc_mcp_server::run(cfg)
                 └─ mcp_server::run(cfg)          ← 步骤 2~6 逐步填充
                      ├─ DocMcpConfig::default()  ← 缺省回退
                      └─ (后续：spec loader / index / handler / axum)
```

---

## 设计要点

1. **`[doc-mcp]` 用可选段而非必填段**：`AppConfig` 其余段全部必填，若新段必填会破坏所有存量 config.toml（解析直接失败）。`Option<DocMcpConfig>` + `#[serde(default)]` 让旧配置照常工作，doc-mcp-server 子命令缺省时按默认值启动——`cargo run doc-mcp-server` 开箱即用，符合该服务的开发工具定位。

2. **默认端口 8081 而非 3000**：gateway 占 8080，3000 是前端（ag-console / Next.js dev）惯用端口，避免同一机器上冲突；8081 与 8080 相邻便于记忆。监听默认 `127.0.0.1` 对齐 ADR-029 决策 5「默认本机 / 内网监听」安全基线，暴露到内网 / 公网由配置显式放开——**放开机制（用户已确认方案 B）**：host 非回环（`0.0.0.0` / `::` / 具体内网 IP）时服务自动 `disable_allowed_hosts()` 放开 rmcp Host 校验，回环 host 保持默认校验；只改 host 即达内网接入，配置面零新增（详见步骤 6 设计要点 2）。

3. **`openapi-path` 相对 cwd 与 gen-doc 默认输出一致**：`fac gen-doc` 无 `-o` 时写 `./openapi.yaml`，两者默认路径天然对齐，减少「spec 在 A 处、服务在 B 处找」的错配。

4. **ARCHITECTURE.md 登记是 ADR-029 决策 4 的硬性要求**：新增应用层模块必须按 §5 同步补全模块归属 / 职责 / 允许依赖 / 自检命令，否则后续 selfcheck 依赖方向检查无据可依。

5. **`mcp_server` 模块顶层即 `run`**：对齐 gateway / worker 的应用层入口形态（`crate::gateway::run(cfg)`），cli 层只做 clap 转发，不承载业务（coding-rule §10 分层定位）。
