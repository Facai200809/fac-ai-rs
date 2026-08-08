# 步骤 5：LoopEngine 首 turn 装配集成

> 文件：`src/agent/external/mcp/mod.rs`、`src/agent/loop_engine.rs`、`src/agent/mod.rs`、`src/agent/tool/registry.rs`
> 依赖：[步骤 2](./02-db-table-and-store.md)、[步骤 4](./04-mcp-tool-adapter.md)

---

## 目标

打通运行时主路径：`LoopEngine::run()` 首 turn（INIT 阶段、首次 REASON 之前）从 DB 拉取启用 server、握手拉工具清单、动态注册 `McpTool` 进 `ToolRegistry`；失败仅跳过该 server 并回写状态，不阻断 loop。

---

## 模块结构

```
src/agent/external/mcp/
├── mod.rs       ← 登记 + 装配入口 load_and_register
├── store.rs     ← （步骤 2 已有：高层 CRUD，落位 agent 层）
├── client.rs    ← （步骤 3 已有）
└── tool.rs      ← （步骤 4 已有）

src/agent/
├── tool/registry.rs   ← 内部存储改 Arc<RwLock<HashMap>>（支持运行时注册，公开 API 不变）
├── loop_engine.rs     ← registry 字段类型调整 + 首 turn 装配挂点 + 读取点适配
├── store.rs           ← ConversationContext 新增 pub fn db() 只读访问器（供装配层取连接）
└── mod.rs             ← build_registry 不变（LoopEngine::new 内部包锁）
```

---

## 核心定义

### agent/tool/registry.rs（内部并发化，公开 API 全部改 &self）

```rust
//! 工具注册中心——内部以 RwLock 保护，支持运行时动态注册（MCP 首 turn 装配）。
//! 公开方法全部改 `&self`（内部读写锁）：LoopEngine::run(&self) 首 turn 可直接注册。

#[derive(Default)]
pub struct ToolRegistry {
    /// name → 工具实例（RwLock：内置注册后仍可动态追加 MCP/A2A 工具）
    tools: RwLock<HashMap<String, Arc<dyn Tool>>>,
}

impl ToolRegistry {
    /// 注册工具（内部 write 锁；重复 name 覆盖 + warn，语义同现状）
    pub fn register(&self, tool: Arc<dyn Tool>) { /* 内部 tools.write() */ }
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> { /* 内部 tools.read() */ }
    pub fn names(&self) -> Vec<String> { /* 内部 tools.read() */ }
    pub fn tool_specs(&self) -> Vec<ToolSpec> { /* 内部 tools.read() */ }
    pub fn len(&self) -> usize { /* 内部 tools.read() */ }
    pub fn is_empty(&self) -> bool { /* 内部 tools.read() */ }
}
```

> 兼容说明：
> 1. `register` 由 `&mut self` 改 `&self`——既有调用方传 `&mut registry`（`register_builtin_tools`）可自动重借用为 `&`，**零改动**；新装配路径在 `run(&self)` 内直接注册。
> 2. `get` 返回 `Option<Arc<dyn Tool>>`（原 `Option<&Arc<dyn Tool>>`）——读锁不可跨调用持有，Arc 克隆替代引用。调用点（loop_engine.rs:594 等）做 `if let Some(tool) = self.registry.get(&call.name)` 微调。

### agent/external/mcp/mod.rs（装配入口）

```rust
//! MCP 扩展层装配入口——首 turn 从 DB 拉取启用 server 并注册工具。

use std::sync::Arc;
use sea_orm::DatabaseConnection;

/// MCP 运行时装配参数（LoopEngine 从 AppConfig 复制标量，不持引用——生命周期安全）
#[derive(Debug, Clone)]
pub struct McpRuntimeConfig {
    /// 单会话装配上限（0 = 不限制）
    pub max_servers: usize,
    /// 单次握手/工具调用超时（秒，复用 tool-timeout-secs）
    pub timeout_secs: u64,
}

/// 首 turn 装配：查询启用 server → 并行握手 → 注册 McpTool → 回写状态
///
/// - `registry`：目标注册表（LoopEngine 首 turn 调用时传入）
/// - `db`：持久化模式连接（纯内存模式不调用本函数）
/// - 单 server 失败：warn + 跳过 + set_server_status(failed, reason)，不向上传播
/// - 返回注册的工具总数（日志用）
pub async fn load_and_register(
    registry: &crate::agent::tool::ToolRegistry,
    db: &DatabaseConnection,
    tenant_id: i64,
    cfg: &McpRuntimeConfig,
) -> anyhow::Result<usize> { { ... } }

/// 单 server 装配（load_and_register 内部按 server 调用；单点超时/失败隔离）
async fn assemble_server(
    registry: &crate::agent::tool::ToolRegistry,
    meta: &McpServerMeta,
    secret: Option<String>,
    cfg: &McpRuntimeConfig,
) -> anyhow::Result<usize> { { ... } }
```

### agent/loop_engine.rs（首 turn 挂点）

```rust
pub struct LoopEngine {
    // ... 既有字段
    /// 工具注册表（值类型；内部 RwLock 支持首 turn 动态注册，见 tool/registry.rs）
    registry: tool::ToolRegistry,
    // ... 其余字段不变
}

pub async fn run(&self, session: &mut Session, user_input: &str) -> anyhow::Result<LoopOutcome> {
    // ── INIT（既有步骤：checkpoint 恢复 / start_batch / 挂起恢复）──

    // ── MCP 首 turn 装配（ADR-009 决策 2）──
    // 条件：持久化模式（store.is_some()）+ 配置启用（cfg.agent.mcp_enable）
    // 位置：checkpoint 恢复与 start_batch 之后、run_inner 之前（保证首 REASON 前可见）
    // 幂等：同一 engine 实例只装配一次（内部 once 标记）；resume 新建 engine 会再次装配
    if let Some(ref store) = self.store {
        if let Some(ref mcp) = self.mcp_cfg {
            if !self.mcp_assembled.swap(true, Ordering::SeqCst) {
                let count = crate::agent::external::mcp::load_and_register(
                    &self.registry,   // ToolRegistry 内部 RwLock，&self 即可注册
                    store.db(),       // ConversationContext 暴露连接（新增只读方法）
                    session.tenant_id,
                    mcp,              // 标量副本（max_servers / timeout），不持 AppConfig 引用
                ).await?;
                tracing::info!(count, "MCP 工具装配完成");
            }
        }
    }

    // 后续流程不变
    let outcome = self.run_inner(session, seed_messages).await?;
    // ...
}
```

### agent/loop_engine.rs（构造与读取点适配）

```rust
impl LoopEngine {
    pub fn new(
        provider: Box<dyn LlmProvider>,
        registry: tool::ToolRegistry,
        hooks: hook::HookEngine,
        store: Option<ConversationContext>,
        event_sink: Arc<dyn StreamEventSink>,
        ctx_cfg: ContextConfig,
    ) -> Self {
        // 新增字段默认值：mcp_cfg = None、mcp_assembled = AtomicBool::new(false)
        // 持久化模式在 build_persistent_engine 中经 setter 注入（见 agent/mod.rs）
        { ... }
    }

    /// 持久化模式注入 MCP 装配参数（build_persistent_engine 调用；纯内存模式不调用）
    ///
    /// 只复制标量（max_servers / timeout_secs）进 `McpRuntimeConfig`，不持有 `&AppConfig`
    /// 引用——LoopEngine 生命周期独立于配置对象，避免自引用
    pub fn enable_mcp(&mut self, cfg: &AppConfig) { { ... } }

    // 读取点适配：tool_entries()（127 行）/ tool_specs()（439 行）/
    //   get()（594/639/649/657/689/707 行）——ToolRegistry 公开 API 签名变化后微调
}
```

### agent/mod.rs（持久化模式注入）

```rust
// build_persistent_engine 内，engine 构造后：
let mut engine = loop_engine::LoopEngine::new(provider, registry, hooks, Some(ctx), sink, ctx_cfg);
if cfg.agent.mcp_enable {
    engine.enable_mcp(cfg);
}
```

---

## 调用关系

```
LoopEngine::run() 首 turn（持久化模式 + mcp_enable）
    ▼
load_and_register(registry, db, tenant_id, cfg)
    ▼ 并行（futures::future::join_all，受 tool-timeout-secs 约束）
assemble_server × N（每个启用 server）
    ├─ list_servers(only_enabled=true) 已在上层完成，此处逐 server：
    ├─ get_decrypted_secret → auth_header（Bearer/ApiKey）
    ├─ connect_and_list_tools(endpoint, auth_header, timeout)
    │    ├─ 成功 → McpTool::new × M → registry.register（重名 warn 覆盖）
    │    │          → set_server_status(connected, last_synced_at)
    │    └─ 失败 → warn + set_server_status(failed, reason)（不传播）
    └─ 计数汇总 → info! 日志
```

---

## 设计要点

1. **`ToolRegistry` 内部 RwLock 而非 LoopEngine 持锁**：把并发化封在注册表内部，公开 API 全部改 `&self`（`register` 的 `&mut` 由调用方重借用兼容，`get` 返回值改 Arc 克隆）——`build_registry` / 内置工具注册零改动，LoopEngine 只多一个"首 turn 调用装配"的挂点。
2. **装配挂在 run() 而非 run_inner()**：run() 是外部调用入口（含 resume），首 turn 语义天然对齐"每次会话开始"；run_inner 是循环体，每轮调用会重复装配——必须放 run()。
3. **幂等标记用 AtomicBool**：同一 engine 实例（同一会话）只装配一次；resume 新建 engine（新进程/新实例）会再次装配——符合"每个会话独立握手"（设计文档 §5 不做跨会话连接复用）。装配失败也标记（同会话不重试），避免每轮重试拖慢 loop。
4. **单 server 失败不阻断 loop**：`load_and_register` 内部逐 server 捕获错误（ADR-009 决策 2），仅 warn + 回写 `failed` 状态；整体永远 Ok——远程 server 故障不能挂起用户会话。
5. **mcp-max-servers 截断**：查询后按 `cfg.agent.mcp_max_servers` 截断（0 = 不限制），防注册表膨胀与握手风暴（对齐设计文档 §4.4）。
6. **纯内存模式不装配**：`store.is_none()`（无 DB）→ 跳过，与"DB 为真相源"一致；`mcp_cfg` 默认 None，仅在持久化模式经 `enable_mcp` 注入。
7. **LoopEngine 不持 `&AppConfig`（mas-review 建议项修复）**：初始设计 `enable_mcp(&mut self, cfg: &AppConfig)` 若把引用存进字段，会让 LoopEngine 生命周期绑定配置对象（`new` 不接收 cfg，自引用问题）。改为复制标量进 `McpRuntimeConfig`（max_servers / timeout_secs），LoopEngine 生命周期独立。
8. **状态回写是诊断写**：`set_server_status` 写 server 表属管理信息更新，非 checkpoint 载荷（checkpoint 红线只约束消息/审计/快照三件套，coding-rule §10.1 不冲突）。
9. **重名处理复用既有语义**：MCP 工具与内置工具重名时 `register` warn 覆盖（registry.rs:39 既有注释"便于调试 MCP 工具与内置工具重名的场景"）——不新增改名策略。

---

## 验收

- [ ] `cargo check` 通过（registry 并发化 + loop_engine 挂点编译无错，既有调用点适配完成）
- [ ] `cargo test`：`test/unit/agent_repl.rs` 等既有用例不回归（ToolRegistry API 兼容）
- [ ] `cargo test mcp`：`test/unit/mcp.rs` 装配用例——mock server 注册成功、失败 server 跳过不报错、mcp_max_servers 截断、纯内存模式不装配
- [ ] 手工验证：`cargo run -- mcp add <mock-server>` + `cargo run -- agent run "调用 <工具名> 做 X"` 实际触发远端调用
