# 步骤 6：CLI 管理命令（mas mcp）

> 文件：`src/cli/mcp.rs`、`src/cli/mod.rs`
> 依赖：[步骤 2](./02-db-table-and-store.md)、[步骤 3](./03-rmcp-client.md)

---

## 目标

提供 `mas mcp` 顶层命令（list / add / remove / enable / disable / inspect），实现 ADR-009 决策 1 的增删改查管理面与决策 4 的信任确认流程（add 时连接测试 + 工具清单展示）。

---

## 模块结构

```
src/cli/
├── mod.rs    ← 登记 pub mod mcp; + 顶层 MCP 子命令
└── mcp.rs    ← 新增：mas mcp 子命令解析与分发
```

---

## 核心定义

### cli/mcp.rs

```rust
//! mas mcp 管理命令（对应设计文档 §4.5）

use clap::{Parser, Subcommand};

/// 顶层 `mas mcp` 参数
#[derive(Parser, Debug)]
pub struct McpArgs {
    #[command(subcommand)]
    pub command: McpSubCommand,
}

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
        /// 目标租户（默认 0 = 平台级）
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 移除 server（软删除）
    Remove {
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 启用 server
    Enable {
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 停用 server
    Disable {
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 重新握手并打印当前工具清单（诊断用）
    Inspect {
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
}

/// 入口：连接 DB → 分发子命令
pub fn run(cfg: &AppConfig, args: McpArgs) -> anyhow::Result<()> { { ... } }
```

### cli/mod.rs

```rust
/// 顶层子命令枚举（新增 MCP 分支）
#[derive(Subcommand, Debug)]
pub enum Commands {
    // ... 既有命令
    /// MCP server 管理（list / add / remove / enable / disable / inspect）
    Mcp(mcp::McpArgs),
}
```

### 信任确认流程（add）

```rust
/// add 时连接测试 + 工具清单展示 + 确认
///
/// 流程：
/// 1. transport 校验（非 "streamable_http" 直接报错）
/// 2. connect_and_list_tools 握手拉工具清单（复用 tool-timeout-secs）
/// 3. 打印 server 摘要 + 工具清单（name + description，上限 20 条防刷屏）
/// 4. 交互确认 y/n；--yes 跳过但打印"未经确认注册"审计提示
/// 5. 确认后 upsert_server（密钥加密落库）
pub async fn confirm_and_add(
    db: &DatabaseConnection,
    cfg: &AppConfig,
    meta: &McpServerMeta,
    auth_secret: Option<&str>,
) -> anyhow::Result<()> { { ... } }
```

---

## 调用关系

```
mas mcp list
    → agent::external::mcp::store::list_servers → 表格输出（对齐 mas skill list 风格）

mas mcp add <endpoint> --name xxx
    → transport 校验 → connect_and_list_tools（握手 + 工具清单）
    → 展示 → 确认（--yes 跳过） → agent::external::mcp::store::upsert_server（加密落库）

mas mcp remove/enable/disable <name>
    → agent::external::mcp::store::{delete_server, set_server_enabled}

mas mcp inspect <name>
    → agent::external::mcp::store::list_servers(单条) + get_decrypted_secret
    → connect_and_list_tools → 打印工具清单 → set_server_status 回写
```

---

## 设计要点

1. **`mas mcp` 为顶层命令而非 `mas agent mcp`**：server 管理是平台级操作（跨 conversation），与 `mas skill` / `mas agent` 平级（对齐 plan 08 步骤 8 设计要点 1）；`cli/mod.rs` 顶层枚举扩展即可。
2. **密钥输入默认走 stdin（rpassword 静默读）**：`--auth-secret` 仅限脚本/CI 场景，交互模式用 rpassword 避免密钥进 shell 历史与进程参数表（项目已有 rpassword 依赖，复用）。
3. **信任确认是流程不是开关**：add 默认展示工具清单并确认（ADR-009 决策 4）；`--yes` 跳过但打印审计提示留痕；握手失败直接报错不落库（server 不可用不注册）。
4. **add 落库前必须握手成功**：连接测试前置——注册表里不允许存在"从未连通"的 server（与 skill 的 audit 前置同理，plan 08 步骤 8 设计要点 2 的镜像）。inspect 提供事后诊断。
5. **认证输入校验**：`auth_type` 限定 none / bearer / api_key（clap value_parser 枚举校验）；bearer/api_key 时 auth_secret 必填，none 时禁止传 secret。
6. **租户默认 0 = 平台级**：对齐 skill CLI 的 tenant_id 约定（平台运维注册全局 server，租户级由后续 gateway 管理面提供）。

---

## 验收

- [ ] `cargo run -- mcp list` 输出空表（或已注册 server）
- [ ] `cargo run -- mcp add <mock-server> --name demo`：展示工具清单 → 确认后落库；`--yes` 路径审计提示出现
- [ ] `cargo run -- mcp add <不可达地址>`：握手失败报错，不落库
- [ ] `cargo run -- mcp remove/enable/disable/inspect demo` 各命令行为正确
- [ ] `cargo test mcp_cli`：`test/unit/mcp.rs` 中 add 校验用例（非法 auth_type、auth_secret 缺失/多余、transport 非法）
