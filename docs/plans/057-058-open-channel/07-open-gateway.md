# 步骤 07：开放进程与开放子集装配

> 文件：`src/gateway/router.rs`、`src/gateway/mod.rs`、`src/cli/mod.rs`、`src/cli/open_gateway.rs`（新增）、`src/cli/gen_doc.rs`、`deploy/config.open.toml.example`（新增）
> 依赖：[步骤 03](./03-router-parameterization.md)（参数化装配）、[步骤 05](./05-tenant-key-auth.md)（鉴权中间件）

---

## 目标

把前六步的零件接成一条通道：新增 `fac open-gateway` 子命令，用**独立进程 + 独立配置 + 独立中间件 + 独立前缀 `/open/v1`** 承载 8 类开放端点（ADR-057 决策 3 / 4 / 5 / 6 / 8 / 11）。

---

## 模块结构

```
src/gateway/
├── router.rs        ← ＋OPEN_ENDPOINTS 常量、build_open_router、build_openapi_open、
│                       归一化路径过滤（本步核心）
└── mod.rs           ← ＋run_open(cfg)

src/cli/
├── mod.rs           ← ＋Commands::OpenGateway、role() 分支、OPEN_NODE_OFFSET、init_snowflake_per_role 分支
├── open_gateway.rs  ← 新增：open-gateway 子命令入口
└── gen_doc.rs       ← ＋--profile full|open

deploy/config.open.toml.example   ← 新增：open 进程裁剪配置模板

src/test/unit/
├── open_router.rs   ← 新增：开放子集路由清单断言（严格比对）
└── mod.rs

src/test/integration/
├── open_channel_smoke.rs   ← 新增：端到端（key 鉴权 → 建会话 → 隔离验证）
└── mod.rs
```

---

## 核心定义

### 1. 开放子集清单（`src/gateway/router.rs`）

```rust
/// 开放子集清单（ADR-057 决策 4 的**唯一事实源**）。
///
/// 路径为**不含 `/open/v1` 前缀**的形式，与进程内实际路由一致。
/// 路由装配、OpenAPI 生成、测试断言三处都读它——「开放了什么」只有一个地方可改。
///
/// ⚠️ 本清单即「对外开放面」的定义。新增条目等于扩大公网攻击面，须走决策流程。
pub const OPEN_ENDPOINTS: &[(&str, &str)] = &[
    ("POST", "/conversation/create"),   // 会话管理（决策 4）
    ("GET",  "/conversation/list"),
    ("GET",  "/conversation/{id}"),     // 详情：依赖 ADR-059 的归属校验（决策 10）
    ("POST", "/chat"),                  // 对话主链路
    ("GET",  "/chat/stream"),
    ("POST", "/chat/stop"),
    ("GET",  "/media/{conversation_id}/{*path}"),   // 产物下载（决策 4）
    ("POST", "/upload/{conversation_id}"),          // 文件上传（决策 4）
];

/// 路径归一化：消除「路由通配符写法」与「OpenAPI 路径参数写法」的差异。
///
/// `/media/{conversation_id}/{*path}`（axum 0.8 通配段）与
/// `/media/{conversation_id}/{path}`（OpenAPI path 参数）指向同一端点，
/// 比对与过滤前统一剥掉 `*`。
pub(crate) fn normalize_route_path(p: &str) -> String {
    p.replace("{*", "{")
}
```

### 2. `RouterAssembly::open_subset()` 与 `build_open_router`（`src/gateway/router.rs`）

`RouterAssembly::open_subset()` 的取值已在[步骤 03](./03-router-parameterization.md) 列出。其中 `endpoint_whitelist` **不手写**，而是从 `OPEN_ENDPOINTS` **派生**（规则：按 Namespace 前缀 `/conversation` 分组，剥掉前缀得到 `/create`、`/list`、`/{id}` 三条），保证「开放了什么」不会出现第二份清单。

```rust
/// 构建开放网关 Router（ADR-057 决策 3 / 4）。
///
/// 结构（外 → 内）：
/// ```
/// /open/v1                                  ← 独立前缀（决策 3）
/// ├── /health                                ← 免鉴权（在鉴权层之外，见设计要点 2）
/// └──（以下全部经 tenant_key_auth）
///     ├── /conversation/{create,list,{id}}   ← 复用 conversation::group().only(...)
///     ├── /chat  /chat/stop  /chat/stream    ← 复用 chat handler（不含 /chat/health）
///     ├── /media/{conversation_id}/{*path}   ← 复用 media handler
///     └── /upload/{conversation_id}          ← 复用 upload handler（独立 body 上限）
/// ```
///
/// **管理面在此进程内物理不存在**（决策 6）：不调用 `namespaces()` 的全量结果，
/// 管理面 handler 未被链接进该 Router。
pub fn build_open_router(state: AppState) -> Router { ... }

/// 开放面健康检查（`GET /open/v1/health`，不鉴权）。
///
/// 独立于 `/chat/health`（决策 4 的开放清单不含后者）；响应体不含版本号、
/// 依赖状态等任何内部信息——公网端点不提供指纹。
async fn open_health() -> impl IntoResponse { ... }
```

### 3. `gateway::run_open`（`src/gateway/mod.rs`）

```rust
/// 开放网关服务启动入口（`fac open-gateway`，ADR-057 决策 5 / 7 / 8）。
///
/// 与 [`run`] 的差异**只有三处**，且都在 AppState 构造上：
/// 1. `jwt_secret: None`      —— 决策 7：不持内部签名密钥
/// 2. `mcp_secret_key: None`  —— 决策 7：不持 MCP 加密主密钥
/// 3. `llm_pubkey_pem: None`  —— 决策 7：open 不写 LLM 资源（`/llm` 不在开放子集）
/// 其余装配（db / redis / workspace）与 `run` 一致——**`workspace_root` 必须保留**（决策 9）。
///
/// 监听地址取 `[open]` 段（决策 8：open 是唯一公网入口）。
pub fn run_open(cfg: &AppConfig) -> anyhow::Result<()> {
    let open = cfg.open.as_ref().ok_or_else(|| anyhow::anyhow!(
        "open 进程缺少 [open] 配置段（validate_for(OpenGateway) 应已拦截）"
    ))?;
    let addr = format!("{}:{}", open.host, open.port);
    // ... 与 run() 同构：连接 db / redis → 构造 AppState → build_open_router → serve
}
```

### 4. CLI 接入（`src/cli/mod.rs` / `src/cli/open_gateway.rs`）

```rust
// cli/mod.rs
pub enum Commands {
    // ... 既有
    /// 启动开放网关（公网面，ADR-057）：仅 /open/v1 开放子集，不挂管理面
    OpenGateway,
}

impl Cli {
    pub fn role(&self) -> ProcessRole {
        match &self.command {
            Commands::OpenGateway => ProcessRole::OpenGateway,
            Commands::Worker => ProcessRole::Worker,
            Commands::Agent { .. } => ProcessRole::Agent,
            Commands::Gateway => ProcessRole::Gateway,
            _ => ProcessRole::Maintenance,
        }
    }
}

/// open 进程相对配置 node_id 的偏移量（ADR-050 的同一教训，ADR-057 决策 11）。
///
/// 冲突根源是**共用 DB 的 ID 空间**：open 进程会写库（建影子身份、建会话、写 job）。
/// worker 用 +8、open 用 +16，模 32 后两两不等（`0~31` 的 5 位 node 字段）。
const OPEN_NODE_OFFSET: i32 = 16;

fn init_snowflake_per_role(cfg: &AppConfig, command: &Commands) {
    let (machine_id, node_id) = match command {
        Commands::Worker => (..., (cfg.system.snowflake_node_id + WORKER_NODE_OFFSET).rem_euclid(32)),
        Commands::OpenGateway => (..., (cfg.system.snowflake_node_id + OPEN_NODE_OFFSET).rem_euclid(32)),
        _ => (cfg.system.snowflake_machine_id, cfg.system.snowflake_node_id),
    };
    crate::shared::models::base::init_snowflake(machine_id, node_id);
}
```

```rust
// cli/open_gateway.rs（纯 clap 转发，与 cli/gateway.rs 同构）
// selfcheck:ignore-coverage
// 纯 clap 转发层，无可测业务逻辑

pub fn run(cfg: &AppConfig) -> anyhow::Result<()> { crate::gateway::run_open(cfg) }
```

### 5. `gen-doc --profile`（`src/cli/gen_doc.rs`）

```rust
GenDoc {
    #[arg(short, long)] output: Option<PathBuf>,
    /// 输出范围：`full`（默认，内部全量接口）/ `open`（开放子集，交付外部平台）
    #[arg(long, default_value = "full")]
    profile: String,
}
```

```rust
// gen_doc.rs
pub fn run(_cfg: &AppConfig, output: Option<PathBuf>, profile: &str) -> anyhow::Result<()> {
    let openapi = match profile {
        "open" => crate::gateway::router::build_openapi_open(),
        _      => crate::gateway::router::build_openapi(&crate::gateway::router::namespaces()),
    };
    // ... 既有落盘逻辑不变
}
```

### 6. `build_openapi_open`（`src/gateway/router.rs`）

```rust
/// 生成开放子集 OpenAPI（路径带 `/open/v1` 前缀，交付外部平台）。
///
/// 与 [`build_open_router`] 的**实际路由逐条对应**——这是本函数存在的唯一理由：
/// 交付给外部平台的 spec 若与实际路径不一致，集成方按文档调必失败。
/// 做法：先组装全量 spec，再按 [`OPEN_ENDPOINTS`]（归一化后 + 前缀）过滤 paths。
/// 「开放了什么」仍只有 [`OPEN_ENDPOINTS`] 一处可改。
pub fn build_openapi_open() -> utoipa::openapi::OpenApi { ... }
```

### 7. `deploy/config.open.toml.example`（新增）

模板要点（完整内容在实现时按 `src/shared/config/config.toml` 逐键核对）：

```toml
# 开放网关（fac open-gateway）配置模板 —— ADR-057 决策 7
#
# ⚠️ 本进程不得持有内部密钥：
#    - gateway.jwt-secret **必须省略该键**（不是置空串）——省略即 None，
#      置空串会得到 Some("")，validate_for(OpenGateway) 会判为「持有了密钥」而拒绝启动。
#    - 本文件不含 [llm] 段（open 不写 LLM 资源）。
#    - agent.mcp-secret-key 留空（open 不管理 MCP）。

[system]
log-level = "info"
snowflake-machine-id = 1
snowflake-node-id = 1          # 与 gateway 同值即可：open 进程按 +16 偏移分配 node（cli/mod.rs）
mode = "product"

[gateway]
host = "127.0.0.1"             # 占位：open 不挂 JWT 通道，此段的值不被使用
port = 8080                    # 占位（open 的监听地址在 [open] 段）
jwt-exp-hours = 1              # 占位
# jwt-secret = <在此处留空即报错>  ← 该键必须整体省略

[open]
host = "0.0.0.0"               # 决策 8：open 是唯一公网入口
port = 8443
external-auto-provision = true # ADR-058 决策 7 的应用级开关

[agent]
mcp-enable = false
skill-enable = false
a2a-enable = false
workspace = "/srv/facai/workspace"   # 决策 9：**必须**与 Worker 指向同一目录
deno-path = "-"                      # 占位（open 不执行沙箱）
max-turns = 1                        # 占位
max-cost-usd = 1.0                   # 占位
tool-timeout-secs = 1                # 占位
max-warm-records = 1                 # 占位
tool-output-max-bytes = 1            # 占位

[worker]
max-concurrency = 1                  # 占位（open 不含 worker 角色，决策 7）

[database] / [redis]                 # 与内网进程同库同实例（决策 12）
```

---

## 调用关系

```
fac open-gateway
  │
  ├─ main.rs：Cli::parse() → role() == OpenGateway → cfg.validate_for(OpenGateway)
  │            （强制检查：jwt-secret 缺失 + [open] 段存在 + workspace 非空）
  ├─ cli::run → init_snowflake_per_role(+16)
  └─ cli/open_gateway::run → gateway::run_open(cfg)
        │
        ├─ connect(db) / create_pool(redis)      ← 与内部进程同库同实例（决策 12）
        ├─ AppState { jwt_secret: None, mcp_secret_key: None, llm_pubkey_pem: None,
        │             workspace_root: <共享目录>, external_auto_provision: <配置> }
        └─ build_open_router(state)
              │
              ├─ RouterAssembly::open_subset()   ← 只挂 conversation 的 3 个端点
              ├─ 复用 chat / media / upload handler（零改动）
              ├─ layer(role_auth)                ← 兜底（角色恒 User，日常不触发，决策 6）
              ├─ layer(tenant_key_auth)          ← 唯一认证入口（步骤 05）
              └─ nest("/open/v1")
                    │
                    ▼
              公网 8443 ──TLS 终结（反代）──▶ open-gateway

同一 DB / Redis / workspace
  ▲
  └─ fac gateway（内网 127.0.0.1:8080，全量接口 + JWT）
     fac worker（消费 agent_run_jobs，写 workspace）
```

---

## 设计要点

1. **`OPEN_ENDPOINTS` 是「对外开放面」的唯一事实源**：路由装配、OpenAPI、测试断言三处读同一份常量。这样「open 进程到底开了什么」只在一个地方可改，也让步骤 09 的验收能给出可 grep 的不变量。
2. **健康检查必须在鉴权层之外**：先对含业务路由的 Router 施加 `.layer(tenant_key_auth)`，**再** `merge` 一个裸的健康检查 Router。若把 `/health` 放在同一 Router 内再 layer，探测就需要携带 key——运维监控得管 key 分发，且 key 泄露面扩大。ADR-057 本身也把 `/chat/health` 与「独立健康检查端点」当成两回事。
3. **`OPEN_NODE_OFFSET = 16`**：与 `WORKER_NODE_OFFSET = 8` 一样，只需保证模 32 后互不相等。`base+8` 与 `base+16` 恒不等 ✓。**不能省这一步**——ADR-050 的真实事故是「两进程共用 node_id → 产出相同 ID → `chat_messages_pkey` 主键冲突」，open 进程会写库（建影子身份、建会话、写 `agent_run_jobs`）。
   - **取模而非相加**：node 只有 5 位（`0~31`），配置值贴近上界时 `base+16` 会溢出该位段（ADR-050 负面后果 2 的同一形态）——故实现用 `rem_euclid(32)` 归一化到合法域。
   - **本条的偏移量计算已抽为纯函数** `cli::offset_node_id(base, command)`，由 `src/test/unit/snowflake_node.rs` 断言「三角色对任意合法 base 两两不等 + 恒落 5 位域」。**纯 grep 级核验不够**：把 `OPEN_NODE_OFFSET` 误写成 `WORKER_NODE_OFFSET` 不会有任何编译错误，既有测试也不会红，只有断言能拦——步骤 09 的不变量 7 因此升级为「grep + 单测」双层。抽纯函数的必要条件是 `init_snowflake` 是 `OnceLock::set`（进程内只能初始化一次），单测无法直接调用 `init_snowflake_per_role`。
4. **`run_open` 与 `run` 的差异只有三处、且集中在 AppState 构造**：这个「差异最小化」本身是设计目标——它保证 `/media`、`/upload`、`/chat` 这些复用 handler 在两侧行为一致。若两侧出现第四处差异，说明开放面正在长出独立语义，应该回去重新审视决策。
5. **`gen-doc --profile open` 而不是新增 `gen-doc-open` 子命令**：两者是同一件事（生成 spec），差别只是一个路径过滤；新增子命令会让 `cli` 的命令表变长而无新能力。
6. **路径归一化（`{*path}` ↔ `{path}`）必须在比对前做**：axum 0.8 的通配段写法与 OpenAPI 的路径参数写法不同，`/media` 恰好同时出现在路由表与文档表里。不归一化的后果不是报错，而是**静默丢文档**（过滤不中 → spec 里没有 `/media` 条目）。
7. **`[gateway]` 段在 open 进程里保留占位值**：`AppConfig.gateway` 是必填段（无 `serde(default)`），若为它加整体 default 会波及所有既有调用点；填占位值的成本是模板里几行注释。这也是步骤 04 设计要点 9「不做细粒度按角色字段白名单」的直接体现。
8. **`config.open.toml.example` 落 `deploy/` 而非 `docs/`**：它是部署资产（与 `scripts/deploy.sh` 同侧），会被实际复制成 `config.open.toml` 使用。模板里「`jwt-secret` 必须整体省略」的注释是本步最容易踩的坑（置空串 ≠ 省略），故在模板与环境校验两处都写。
9. **`role_auth` 仍保留在开放面上**（决策 6）：外部身份恒 `role = User`，而 `/open/v1/*` 不以任何白名单前缀开头 → `role_allows_path` 恒返回 `true`，日常零成本。它的价值是：将来若有人误把管理面 Namespace 加进开放子集，`/user` 这类路径会在路径层被拦（且此时该进程的 `AuthUser` 来自 key 通道，角色为 `User` → 403）。**这是「成本为零的兜底」的典型应用，不是冗余。**
10. **`init_snowflake_per_role` 的 `OpenGateway` 分支必须先于 `build_open_router` 执行**：中间件与 handler 都会 `next_id()`（建影子身份 / 建会话）。`base::init_snowflake` 是 `OnceLock::set`，二次调用静默失败，故只能在 `cli::run` 里按角色初始化一次——与 `database-contract.md` §1 的既有约束一致。

---

## 验收

```bash
cargo check
cargo test --lib open_router
cargo test --lib -- integration::open_channel_smoke --ignored --nocapture

# 配置文件存在性与拦截
cargo run -- open-gateway                    # 用完整 config.toml（含 jwt-secret）→ 必须启动失败
FACAI_CONFIG=deploy/config.open.toml cargo run -- open-gateway   # → 正常启动

# 开放子集 spec
cargo run -- gen-doc --profile open -o /tmp/open.yaml
```

- [ ] `route_paths()` 精确等于 `OPEN_ENDPOINTS`（无多、无少）——**这是本步最关键的断言**
- [ ] 开放进程的 Router 不含任何管理面路径（`/user` / `/llm` / `/skill` / `/tenant` / `/mcp` / `/group` / `/app-key` / `/agent`）
- [ ] `GET /open/v1/health` 无 key 可达；`GET /open/v1/conversation/list` 无 key → 401
- [ ] `POST /open/v1/conversation/create` 带合法 key → 200，`conversation.user_id` = 影子行 id
- [ ] `GET /open/v1/conversation/{他人会话 id}` → **404**（ADR-059 归属校验生效，无需额外代码）
- [ ] `PUT /open/v1/conversation/{id}` / `DELETE` → **405**（**非 404**）
  > 订正（2026-10-08，实测）：原文写 404，实际是 405。机制：open 子集经 `conversation::group().only([...])` 只保留
  > `POST /create` / `GET /list` / `GET /{id}`，`/conversation/{id}` **这条路径仍然存在**（GET 已注册），
  > 只是 PUT/DELETE 两个方法未注册 → axum 的 method-not-allowed 回退给出 **405**（带 `Allow` 头）。
  > 与上一行的「404」区分：404 是**路径整体不存在**（如 `/open/v1/user/list`、跨租户的他人会话 id），
  > 405 是**路径存在但方法未开放**。两者对集成方的语义不同——405 明确告知「这个资源存在、方法不开放」，
  > 404 不给任何存在性线索。集成指南按此口径编写。
  > **不违反 ADR-057 决策 6 的最小暴露原则**：405 只对**已公开在交付 spec 里**的路径发生
  > （`/conversation/{id}` 本就是开放端点，其存在性无需保密）；管理面路径依然整体不存在、返回 404，
  > 「不挂载」带来的「无误配泄露面」结论不受影响。
- [ ] `GET /open/v1/swagger-ui` / `/open/v1/api-docs/openapi.json` → 404（未挂载）
- [ ] `gen-doc --profile open` 产出的 spec 中每条 path 都能与 `OPEN_ENDPOINTS` 对上（含 `/media`）
- [ ] 用完整 `config.toml` 启动 open 进程 → 启动失败，文案指向 ADR-057 决策 7
- [ ] open 进程与 gateway 同时运行，各自建会话，`node_id` 位不同（取两行 `id` 比对 node 位）
  > 运行态比对留待部署时执行（需真实 key 与外部调用方）；**静态侧已由 `src/test/unit/snowflake_node.rs` 覆盖**（三角色偏移对任意合法 base 两两不等 + 恒落 5 位域），不必等到运行态才发现退化
