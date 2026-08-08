# 步骤 1：配置扩展 + McpServerMeta 共享类型

> 文件：`src/shared/schema/mcp.rs`、`src/shared/config/loader.rs`、`src/shared/config/config.example.toml`
> 依赖：无（基础类型先行）

---

## 目标

定义 MCP server 的跨层共享数据结构（`McpServerMeta` / 认证类型 / 状态枚举），并扩展配置项（激活既有 `mcp-enable` 语义 + 新增装配上限）。

---

## 模块结构

```
src/shared/schema/
├── mod.rs        ← 登记 pub mod mcp;
└── mcp.rs        ← 新增：McpServerMeta + McpAuthType + McpServerStatus

src/shared/config/
├── loader.rs             ← AgentConfig 新增 1 字段
└── config.example.toml   ← 同步示例配置
```

---

## 核心定义

### shared/schema/mcp.rs（纯数据、无 IO、无 agent 依赖，对齐 skill.rs 范式）

```rust
//! MCP 共享类型——server 元数据与 DB 持久化的统一结构。
//! 传输形式本期仅 Streamable HTTP（ADR-009 决策 3）。

use serde::{Deserialize, Serialize};

/// 认证方式（决定 add 时如何注入 Authorization header）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpAuthType {
    /// 无认证
    None,
    /// Bearer token（Authorization: Bearer <secret>）
    Bearer,
    /// API Key（Authorization: ApiKey <secret>）
    ApiKey,
}

/// server 运行态（CLI list 展示与诊断用；非装配依据——装配只看 enabled）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpServerStatus {
    /// 尚未尝试握手（新建）
    Unknown,
    /// 最近一次握手 + tools/list 成功
    Connected,
    /// 最近一次握手/调用失败（last_error 存原因）
    Failed,
}

/// MCP server 元数据（CLI 管理与首 turn 装配的基础）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerMeta {
    /// server 名（1-64 字符，唯一约束 tenant_id + name + deleted_at）
    pub name: String,
    /// 描述（CLI list 展示）
    pub description: String,
    /// Streamable HTTP 端点 URL
    pub endpoint: String,
    /// 传输形式（本期固定 streamable_http，字段预留枚举语义）
    pub transport: String,
    /// 认证方式
    pub auth_type: McpAuthType,
    /// 是否启用（首 turn 装配过滤）
    pub enabled: bool,
    /// 运行态
    pub status: McpServerStatus,
    /// 最近一次失败原因（None = 无）
    pub last_error: Option<String>,
    /// 最近一次成功 tools/list 时间戳（毫秒，None = 未同步）
    pub last_synced_at: Option<i64>,
}
```

> 注：`auth_secret` **不进入** `McpServerMeta`（明文永不跨越 DB 边界），store 层单独用密文读写（步骤 2）。

### shared/config/loader.rs（AgentConfig 扩展）

```rust
pub struct AgentConfig {
    // ... 既有字段（mcp_enable / skill_enable / a2a_enable / llm / ...）

    /// 单会话 MCP server 装配上限（防注册表膨胀；0 = 不限制），默认 10
    #[serde(rename = "mcp-max-servers", default = "default_mcp_max_servers")]
    pub mcp_max_servers: usize,
}

/// 默认装配上限
fn default_mcp_max_servers() -> usize { 10 }
```

### config.example.toml 同步

```toml
[agent]
mcp-enable = true            # 已有字段（本计划激活其语义）
mcp-max-servers = 10         # 新增：单会话 MCP server 装配上限（0 = 不限制）
```

### validate() 豁免名单

`mcp_max_servers` 为上限值而非必填开关，语义同 `skill_max_catalog`——0 表示不限制，需加入 `validate()` 的 `EXEMPT_FIELDS` 豁免名单（对齐 plan 08 步骤 1 设计要点 2）。

---

## 调用关系

```
AppConfig::from_file → validate → agent::run_loop / cli::mcp
                               ├─ cfg.agent.mcp_enable        → 是否装配 MCP（步骤 5）
                               ├─ cfg.agent.mcp_max_servers   → 装配截断（步骤 5）
                               └─ shared::db::mcp_store       → CRUD 返回 McpServerMeta（步骤 2）
```

---

## 设计要点

1. **`McpServerMeta` 放 shared/schema 而非 agent 层**：`agent/external/mcp/store.rs`、CLI、agent 装配三方共用；放 agent 会让 shared 反向依赖 agent（红线）。与 `SkillMeta` 同理由（plan 08 步骤 1 设计要点 1）。
2. **不复用/合并 `SkillMeta`（复用决策树记录）**：决策树检索 `shared/schema/skill.rs` 后判定——`SkillMeta`（location/base_dir/source/trust/version/author）与 `McpServerMeta`（endpoint/transport/auth_type/status）是两个**不同领域实体**的元数据，仅"name/description/enabled"字段名雷同；合并成一个通用 `ExtensionMeta` 需引入 kind 标签与大量 Option 字段，属过度抽象（coding-rule §8 反对为复用而复用）。**复用的是范式**：同构的 schema 放置、建表 + store 高层函数、CLI 管理（ADR-009 决策 1"管理方式参考 skill"指范式而非类型）。
3. **`auth_secret` 不进共享结构**：明文是敏感数据，只允许在"add 输入 → 加密落库"与"装配读库 → 注入 header"两个瞬时边界出现，不随结构体传播（避免误打印/误序列化）。
4. **`transport` 用 String 而非枚举**：本期仅 streamable_http 一个合法值，枚举反而增加无效分支；字段语义预留（对齐 plan 08 对 source 的处理是枚举——但 MCP 传输只有一种实现，String + 校验常量足够）。校验：`add` 时 transport 非 "streamable_http" 直接报错。
5. **`status` 只是诊断信息**：装配依据只有 `enabled`，status 失败不回退 enabled——CLI 可查 failed 原因后 disable，避免隐性失效。
6. **新增配置字段用 `#[serde(default)]`**：既有 `config.toml` 无新字段可正常解析（向后兼容，对齐 plan 08 步骤 1 设计要点 2）。
---

## 验收

- [ ] `cargo check` 通过（新 schema 类型 + 配置字段编译无错）
- [ ] `cargo test config` 通过（新增字段的解析/校验用例，`test/unit/config.rs`：默认值 10、0 豁免不报错、无新字段旧配置兼容）
- [ ] `cargo test mcp` 通过（`test/unit/mcp.rs`：`McpServerMeta` 序列化往返、auth_type 枚举序列化）
