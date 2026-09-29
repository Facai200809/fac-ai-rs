# 步骤 04：配置按进程角色裁剪

> 文件：`src/shared/config/loader.rs`、`src/main.rs`、`src/cli/mod.rs`、`src/gateway/mod.rs`、`src/gateway/middleware/jwt.rs`
> 依赖：无（阶段 2 基础设施，可与 01 / 02 / 03 并行）

---

## 目标

让「open 进程不持有内部密钥」从**运维承诺**变成**配置校验强制 + 类型层可见**：新增进程角色维度校验，`jwt-secret` 字段类型化可选，并让 open 角色**要求**该字段确实缺失（ADR-057 决策 7）。

---

## 模块结构

```
src/shared/config/
└── loader.rs        ← ProcessRole / OpenConfig / jwt_secret 可选化 / validate_for

src/
├── main.rs          ← CLI 解析上提入口，先定角色再校验
├── cli/mod.rs       ← Cli / Commands 改 pub；Cli::role() 角色映射；run(cfg, cli)
├── gateway/mod.rs   ← AppState.jwt_secret: Option<String>；run() 适配
└── gateway/middleware/jwt.rs  ← jwt_auth / issue_token 按 Option 处理（fail-closed）

src/test/unit/
├── config.rs        ← 既有：补 validate_for 各角色用例
└── jwt_auth.rs      ← 既有：补「无 jwt_secret 时 fail-closed」用例
```

---

## 核心定义

### 1. `ProcessRole`（`src/shared/config/loader.rs`）

```rust
/// 进程角色——决定配置裁剪形态与校验口径（ADR-057 决策 7）。
///
/// 角色是**装载与校验维度**，不是权限维度：它不是运行时 ACL，只回答
/// 「这个进程按哪些默认值 / 哪些必填项装载配置」。
///
/// `config/` 是叶子模块，不能依赖 `cli`，故枚举定义在此、
/// 「子命令 → 角色」的映射放在 `cli/mod.rs`（`cli → shared` 合法方向）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessRole {
    /// 内网 HTTP 网关（`fac gateway`）：全量配置
    Gateway,
    /// 公网开放网关（`fac open-gateway`）：裁剪配置，不持内部密钥
    OpenGateway,
    /// 后台 Worker（`fac worker`）：需 agent 段与 LLM 私钥
    Worker,
    /// Agent CLI / REPL（`fac agent`）
    Agent,
    /// 其余维护型子命令（migration / admin / skill / mcp / test / gen-doc / doc-mcp-server）
    Maintenance,
}
```

### 2. `OpenConfig`（`src/shared/config/loader.rs`）

```rust
/// `[open]` 段——开放网关（`fac open-gateway`）专属配置（ADR-057 决策 8）。
///
/// 独立成段而非并入 `[gateway]`：open 是独立进程、独立监听地址，
/// 且它的存在本身就是「我按开放角色启动」的信号（见 `validate_for` 的反向检查）。
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct OpenConfig {
    /// 监听地址。open 是唯一公网入口（ADR-057 决策 8），故生产应为 `0.0.0.0` / 具体公网网卡；
    /// 反之内网 gateway 的 `[gateway] host` 不得绑 `0.0.0.0`（该约束由部署侧保证，不在代码层强校验）。
    pub host: String,
    pub port: u16,
    /// 外部身份自动开户开关（ADR-058 决策 7 的应用级开关）。
    /// `false` 时未开户的外部标识一律 401，不建号。
    #[serde(rename = "external-auto-provision", default = "default_true")]
    pub external_auto_provision: bool,
}

fn default_true() -> bool { true }
```

`AppConfig` 增可选段（与 `doc_mcp` / `llm` / `policy` 同位）：`pub open: Option<OpenConfig>`（`#[serde(default, skip_serializing_if = "Option::is_none")]`）。

### 3. `GatewayConfig.jwt_secret` 类型化（`src/shared/config/loader.rs`）

```rust
pub struct GatewayConfig {
    pub host: String,
    pub port: u16,
    /// JWT 签名密钥（HMAC-SHA256）。
    ///
    /// `Option`：**open 进程没有它才是正确状态**（ADR-057 决策 7）。
    /// 改为 `Option` 使这一事实在类型层可见——而不是靠「空串」这种隐式约定。
    /// `skip_serializing_if` 让 `None` 在语义校验时根本不出现在 JSON 里（天然免于非空校验）。
    #[serde(rename = "jwt-secret", default, skip_serializing_if = "Option::is_none")]
    pub jwt_secret: Option<String>,
    #[serde(rename = "jwt-exp-hours")]
    pub jwt_exp_hours: i64,
}
```

### 4. 角色校验（`src/shared/config/loader.rs`）

```rust
impl AppConfig {
    /// 校验配置（全量口径，等价于 [`ProcessRole::Gateway`]）。
    ///
    /// 保留此入口给既有调用点与单测；生产入口改用 [`Self::validate_for`]。
    pub fn validate(&self) { self.validate_for(ProcessRole::Gateway) }

    /// 按进程角色校验配置；任一校验不过即打印全部错误并 `exit(1)`。
    pub fn validate_for(&self, role: ProcessRole) {
        let errors = self.collect_errors_for(role);
        if !errors.is_empty() {
            eprintln!("配置校验失败（角色：{role:?}）：");
            for e in &errors { eprintln!("  - {e}"); }
            std::process::exit(1);
        }
    }

    /// 收集按角色校验的错误列表（不打印、不退出，供单测断言）。
    pub fn collect_errors_for(&self, role: ProcessRole) -> Vec<String> {
        // 1. 通用遍历校验（现有 collect_field_errors，EXEMPT_FIELDS 不变）
        // 2. system.mode 枚举校验（现有逻辑不变）
        // 3. 角色专属检查（见下）
    }

    /// 角色专属检查项。
    ///
    /// - `OpenGateway`（**正向**）：`[open]` 段必须存在（否则无法确定监听地址）
    /// - `OpenGateway`（**反向，关键**）：`gateway.jwt-secret` **必须为 `None`**
    /// - `OpenGateway`（正向）：`agent.workspace` 必须非空（ADR-057 决策 9：与 Worker 共享
    ///   workspace 是 `/media` 与 `/upload` 的硬前提）
    /// - 其余角色：无额外检查
    fn collect_role_errors(&self, role: ProcessRole, errors: &mut Vec<String>) { ... }
}
```

反向检查的文案（关键：让运维一眼明白为什么启动失败）：

```
gateway.jwt-secret 必须留空——open 进程不得持有内部签名密钥（ADR-057 决策 7）。
若确需内网网关，请用 fac gateway 启动。
```

### 5. 入口顺序调整（`src/main.rs` + `src/cli/mod.rs`）

`Cli` / `Commands` 提升为 `pub`，`run` 改为接收已解析的命令：

```rust
// main.rs
use clap::Parser;   // 新增

let cfg = shared::config::loader::AppConfig::from_file(&path)?;

// 进程角色由子命令决定，而配置校验按角色裁剪——故 CLI 解析必须上提到校验之前。
// 这是 ARCHITECTURE.md §4.3「入口处加载并校验」在按角色校验后的必然顺序。
let cli = cli::Cli::parse();
cfg.validate_for(cli.role());

let _log_guard = shared::logger::logging::init(&cfg.system.log_level, cfg.system.mode == "dev");
tracing::debug!("配置加载与初始化完成，分发到 CLI 子命令");
cli::run(cfg, cli)
```

```rust
// cli/mod.rs
impl Cli {
    /// 子命令 → 进程角色（配置裁剪与校验维度，ADR-057 决策 7）。
    pub fn role(&self) -> ProcessRole { ... }
}

pub fn run(cfg: AppConfig, cli: Cli) -> anyhow::Result<()> {
    crate::shared::policy::init(cfg.policy.as_ref());
    init_snowflake_per_role(&cfg, &cli.command);
    match cli.command { /* 既有分支 + OpenGateway（步骤 07 接入） */ }
}
```

### 6. `AppState.jwt_secret` 类型化 + fail-closed（`src/gateway/mod.rs` / `middleware/jwt.rs`）

```rust
// gateway/mod.rs
pub struct AppState {
    pub db: sea_orm::DatabaseConnection,
    /// JWT 签名密钥。`None` = 本进程不承载 JWT 通道（open 进程），
    /// 此时 `jwt_auth` 对一切请求 fail-closed（见 middleware/jwt.rs）。
    pub jwt_secret: Option<String>,
    // ... 其余字段不变
}
```

```rust
// middleware/jwt.rs
pub async fn jwt_auth(
    State(state): State<AppState>, mut req: Request<Body>, next: Next,
) -> Result<Response, StatusCode> {
    let path = req.uri().path();
    if PUBLIC_PATHS.iter().any(|p| path.starts_with(p)) {
        return Ok(next.run(req).await);
    }

    // 无密钥 ⇒ 本进程不承载 JWT 通道 ⇒ 一律拒绝（fail-closed）。
    // 这是 ADR-057 决策 6「保留 role_auth 作为误配兜底」的必需配套：
    // open 进程若因误配挂上了 jwt_auth，它拿不到密钥，只能全拒，而非用空密钥验签。
    let Some(secret) = state.jwt_secret.as_deref() else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    // ... 后续 decode / 注入 AuthUser 逻辑不变（secret 替换为 state 取出的值）
}

pub fn issue_token(state: &AppState, ...) -> anyhow::Result<String> {
    let secret = state
        .jwt_secret
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("本进程未配置 jwt-secret，无法签发 token"))?;
    // ... 其余不变
}
```

---

## 调用关系

```
main.rs
  ├─ AppConfig::from_file(path)
  ├─ Cli::parse()                    ← 上提（角色决定校验口径）
  ├─ cfg.validate_for(cli.role())
  └─ cli::run(cfg, cli)
        └─ init_snowflake_per_role(&cfg, &cli.command)   ← 步骤 05 补 OpenGateway 分支

validate_for(role) 的差异（当前唯一实质差异）
  Gateway       ：jwt-secret 必填（缺失 → 报错）
  OpenGateway   ：jwt-secret 必须缺失（存在 → 报错）；[open] 段必填；agent.workspace 必填
  Worker/Agent/Maintenance：同 Gateway 口径（jwt-secret 必填）

AppState.jwt_secret
  fac gateway      → Some(<配置值>)
  fac open-gateway → None                ← 类型层无密钥，jwt_auth 若被误挂即全拒
```

---

## 设计要点

1. **`validate_for(OpenGateway)` 的核心是「要求缺失」，不是「允许缺失」**：如果只是把 `jwt-secret` 改 `Option` 并允许为空，那运维把完整 `config.toml` 拿去启 open 进程也能起来——密钥面收敛白做。ADR-057 决策 7 的意图是**公网进程内存中不含 `jwt_secret`**，故校验必须是双向的：open 角色带密钥即启动失败，并给出「若确需内网网关请用 `fac gateway`」的指引。
2. **`Option<String>` + `skip_serializing_if` 是「天然免于非空校验」**：`collect_field_errors` 遍历的是序列化后的 JSON，`None` 不产生键，自然不会被判为空。故不需要给 `jwt-secret` 加豁免表条目——这避免了「豁免表随角色膨胀」的脆弱设计。
3. **`ProcessRole` 定义在 `config/`、映射在 `cli/`**：`shared/config` 是叶子模块（`ARCHITECTURE.md` §3.2-2），不能 import `cli`。角色枚举是配置语义（属 config），而「哪个子命令对应哪个角色」是 CLI 语义（属 cli）。这个切分不是为了好看——它决定了依赖方向是否合法。
4. **CLI 解析上提到 `main.rs` 是必然的，不是风格问题**：角色来自子命令，角色决定校验口径，校验必须在「加载后立即」发生（§4.3）。三者构成一条链，任何一环后移都会导致「先用错误口径校验过再发现角色不对」。
5. **`jwt_auth` 取不到密钥时返回 401 而非 500**：语义上「本进程不提供 JWT 通道」等价于「一切 Bearer 凭据都无效」，401 是正确状态码；500 会暗示「服务有故障、可重试」，误导排查方向。
6. **`issue_token` 返回 `Err` 而非 panic**：它在 `#[cfg(test)]` 与 handler 中被调用，panic 会击穿 handler；`anyhow::Result` 与既有签名一致（`issue_token` 本就返回 `Result`）。
7. **`[open]` 独立成段而非并入 `[gateway]`**：①open 是独立进程、独立监听；②段的存在本身是「按开放角色启动」的显式信号；③避免 `[gateway] host` 的「内网绑 `127.0.0.1`」与 open 的「公网绑 `0.0.0.0`」在同一段里语义打架。
8. **非 open 角色不校验 `[open]` 段**：单机部署可能用一份 `config.toml` 同时供 gateway / worker 使用，此时带上 `[open]` 段是无害的（便于维护一份模板）。对非 open 角色报错会造成「配置必须按角色分文件」的强约束，收益为零。
9. **不做「按角色跳过 agent 段」之类的细粒度裁剪**：open 进程的裁剪配置里，非必需字段填占位值即可（见 `deploy/config.open.toml.example`）。为「少填几个无意义的字段」引入一套按角色的字段白名单，会让 `collect_errors` 从「遍历全树」退化为「按段列举」——后者的维护成本远高于前者。
10. **`skills_dir` / `skill_import_staging` 保持 `String`**（README 偏差表 #1）：它们是功能面路径，不是密钥面。open 进程不挂技能路由（步骤 03 的 `skill_multipart = false`），这两个字段永不被读；类型化收益不抵其波及面（改 `Option` 会波及 `skill.rs` 全部使用点）。**这与 `jwt_secret` 的差异恰好说明了取舍标准：只看「是否可能被真实读取」。**

---

## 验收

```bash
cargo check
cargo test --lib config
cargo test --lib jwt_auth

# 手动验证三条（同一份 config.toml，改 [open] 段与 jwt-secret 存在性）
cargo run -- gateway                      # 正常启动（jwt-secret 存在）
cargo run -- open-gateway                 # 需 [open] 段 + jwt-secret 留空
```

- [ ] `fac gateway` 在 `jwt-secret` 缺失时启动失败并给出非空校验文案
- [ ] `fac open-gateway` 在 `jwt-secret` **存在**时启动失败，文案指向 ADR-057 决策 7
- [ ] `fac open-gateway` 在缺 `[open]` 段时启动失败
- [ ] `fac open-gateway` 在 `agent.workspace` 为空时启动失败
- [ ] `fac worker` / `fac migration` 等行为与改造前**逐字一致**（回归）
- [ ] `AppState.jwt_secret == None` 时 `jwt_auth` 对非白名单路径一律 401
- [ ] `issue_token` 在 `None` 时返回 `Err` 而非 panic
