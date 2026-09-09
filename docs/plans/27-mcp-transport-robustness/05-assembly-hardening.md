# 步骤 5：装配加固（并行握手 + 退避重试 + 超时分层，Phase 2）

> 文件：`src/agent/external/mcp/mod.rs`
> 依赖：[步骤 3](./03-unified-connector.md)（统一连接入口返回 `McpConnectError`）

---

## 目标

强化多 server 装配路径：把逐 server 串行握手改为**并发握手（受上限与并发度约束）**、为瞬时失败增加**有限退避重试**（解密只做一次、状态回写在重试耗尽后）、把单一 `timeout` 拆成**分阶段超时**——降低首 turn 延迟、消除偶发抖动误判。重试判定直接依赖 `McpConnectError::is_retryable()`（步骤 2）。

---

## 模块结构

```
src/agent/external/mcp/mod.rs   ← load_and_register / load_and_register_for_agent / assemble_one 改造
```

---

## 核心定义

### mod.rs（装配入口重构）

```rust
pub async fn load_and_register(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    tenant_id: i64,
    cfg: &McpRuntimeConfig,
) -> anyhow::Result<usize> {
    let servers = store::list_servers(db, tenant_id, true).await?;
    assemble_parallel(registry, db, tenant_id, cfg, &servers).await
}

pub async fn load_and_register_for_agent(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    cfg: &McpRuntimeConfig,
    tenant_id: i64,
    bound: &[McpServerMeta],
) -> anyhow::Result<usize> {
    assemble_parallel(registry, db, tenant_id, cfg, bound).await
}

/// 并发装配：先按 max_servers 截断，再 Semaphore 限并发 join_all
async fn assemble_parallel(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    tenant_id: i64,
    cfg: &McpRuntimeConfig,
    servers: &[McpServerMeta],
) -> anyhow::Result<usize> {
    let servers = truncate(servers, cfg.max_servers); // 截断沿用现有
    let sem = Arc::new(tokio::sync::Semaphore::new(cfg.assemble_concurrency));
    let tasks = servers.iter().map(|meta| {
        let sem = sem.clone();
        async move {
            let _permit = sem.acquire().await.unwrap_or_else(|_| unreachable!());
            assemble_one(registry, db, meta, cfg, tenant_id).await
        }
    });
    let counts = futures::future::join_all(tasks).await;
    Ok(counts.into_iter().sum())
}
```

### assemble_one（解密一次 + 退避重试 + 状态回写）

```rust
/// 单个 server 装配（解密密钥 → 握手段退避重试 → 回写状态），单点失败不向上传播
async fn assemble_one(
    registry: &ToolRegistry,
    db: &DatabaseConnection,
    meta: &McpServerMeta,
    cfg: &McpRuntimeConfig,
    tenant_id: i64,
) -> usize {
    let timeout = Duration::from_secs(cfg.timeout_secs);

    // 1. 解密密钥（一次性；确定性失败直接写 Failed 并 return 0，不重试）
    let secret = { /* 沿用现有 get_decrypted_secret 逻辑，失败路径照旧写 Failed + return 0 */ };

    // 2. 握手段退避重试（解密已前置，重试不重解密）
    match retry_assemble_server(registry, meta, secret.as_deref(), timeout, cfg).await {
        Ok(count) => {
            store::set_server_status(db, tenant_id, &meta.name,
                McpServerStatus::Connected, None, Some(now_millis())).await.ok();
            count
        }
        Err(e) => {
            tracing::warn!(server = %meta.name, endpoint = %meta.endpoint, error = %e,
                "MCP server 装配失败，跳过");
            store::set_server_status(db, tenant_id, &meta.name,
                McpServerStatus::Failed, Some(&e.to_string()), None).await.ok();
            0
        }
    }
}

/// 握手段退避重试：仅瞬时错误（is_retryable）重试，确定性错误立即返回
async fn retry_assemble_server(
    registry: &ToolRegistry,
    meta: &McpServerMeta,
    auth_header: Option<&str>,
    timeout: Duration,
    cfg: &McpRuntimeConfig,
) -> Result<usize, McpConnectError> {
    let mut attempt = 0u32;
    loop {
        match assemble_server(registry, meta, auth_header, timeout).await {
            Ok(count) => return Ok(count),
            Err(e) if e.is_retryable() && attempt < cfg.connect_max_retries => {
                let backoff = cfg.connect_retry_backoff_ms << attempt; // 指数
                tokio::time::sleep(Duration::from_millis(backoff) + jitter()).await;
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

/// 单 server 装配（握手 + 工具拉取 + 注册），返回 McpConnectError
async fn assemble_server(
    registry: &ToolRegistry,
    meta: &McpServerMeta,
    auth_header: Option<&str>,
    timeout: Duration,
) -> Result<usize, McpConnectError> {
    // 握手 + 拉取（传入 meta.transport 三态分派）
    let (connection, remote_tools) =
        connect_and_list_tools(&meta.name, &meta.endpoint, meta.transport, auth_header, timeout).await?;

    // 共享连接（Arc）+ 注册（沿用现有 McpTool 包装）
    // ...
    Ok(count)
}
```

### 配置扩展（McpRuntimeConfig）

```rust
pub struct McpRuntimeConfig {
    pub max_servers: usize,
    pub timeout_secs: u64,
    pub secret_key: Option<String>,
    /// 新增：装配并发度（1 = 串行回退；默认 4）
    pub assemble_concurrency: usize,
    /// 新增：瞬时错误最大重试次数（默认 2，即最多 2 次额外重试）
    pub connect_max_retries: u32,
    /// 新增：退避基间隔（毫秒，默认 200）
    pub connect_retry_backoff_ms: u64,
}
```

> **配置五处同步**：新增字段需在 `LoaderPhaseFinalize` 环节补齐——`config.toml`（注释示例）、`config.example.toml`、`shared/config/loader.rs` 的 `AgentConfig`（kebab-case 字段 + `Default`）、`validate()` 校验/豁免，以及 **LoopEngine `enable_mcp` 复制点**（[loop_engine.rs:278-282](<../../../src/agent/loop_engine.rs#L278-L282>) 现有 `mcp_max_servers` / `tool_timeout_secs` / `mcp_secret_key` 的复制处，新增三字段一并复制标量到 `McpRuntimeConfig`）。缺任一处，字段不生效或 `cargo check` 报未初始化。

### 分阶段超时

现有单一 `timeout` 拆为三段约束（在 `assemble_server` 内用 `tokio::time::timeout` 分别包裹）：

```
connect_timeout   scheme://host 连通（Auto 态探测阶段已覆盖，此处对齐）
handshake_timeout serve() 握手（initialize + initialized）
list_tools_timeout tools/list 拉取（含 list_tools 内部瞬时重试）
```

三段对上层用同一个 `timeout_secs` 传递，先在日志与错误码上分层，不新增独立配置项（避免过度配置）。

---

## 调用关系

```
load_and_register / load_and_register_for_agent
   └─ assemble_parallel
        ├─ truncate（max_servers 截断）
        ├─ Semaphore 限并发（assemble_concurrency）
        └─ join_all { per-server: assemble_one }
               ├─ 解密（一次）
               ├─ retry_assemble_server（is_retryable 瞬时重试 + 指数退避）
               │     └─ assemble_server → connect_and_list_tools(meta.transport, ...)
               └─ 重试耗尽后：Connected / Failed 回写
```

---

## 设计要点

1. **并发用 `Semaphore + join_all`，而非无限并发**：`max_servers` 是总量上限，`assemble_concurrency` 是并发度上限（默认 4）——防止数十 server 同时握手打满连接（ADR-009 理由「握手风暴」）；并发度 1 即回退到串行，与现状行为等价。
2. **解密只做一次、重试只包握手段**：解密（`get_decrypted_secret`）是确定性操作，重试无意义；把它前置在 `retry_assemble_server` 之外，重试循环只包 `assemble_server`（握手+拉取），避免每轮重复解密、也避免首次失败就写 `Failed` 的抖动词误（对比现状 [mod.rs:166-200](<../../../src/agent/external/mcp/mod.rs#L166-L200>) 的 `match assemble_server` 单次即回写）。
3. **只对 `is_retryable` 瞬时错误重试**（评审决策 2 的落点）：NetworkUnreachable / Timeout / ServerError 可重试；MethodNotAllowed / NotFound / Unauthorized / Protocol 立即失败——重试判定直接 `e.is_retryable()`，分类语义由 `McpConnectError` 类型强制，不再散落字符串判断。
4. **指数退避 + jitter + 上限**：`backoff_ms * 2^attempt + jitter`，整体受 `connect_max_retries` 上限（默认 2）约束，防重试风暴（ADR-041 决策 4）。
5. **分阶段超时只拆不增配置**：复用 `timeout_secs` 分三段包裹，把 DNS/握手/拉取在日志与错误码上区分即可；独立配置项留待确有调优需求时再引入（coding-rule §8 反对过度配置）。
6. **状态回写语义与时机一致**：仍只在「确定性失败」或「重试耗尽」后写 `Failed(last_error)`，成功写 `Connected(last_connected_at)`；`enabled` 不被隐性改动（沿用现状语义 + ADR-009 理由）。

---

## 验收

- [ ] `cargo check` 通过（并发/重试改造 + 三字段复制编译无错）
- [ ] `cargo test mcp_assembly` 通过：`truncate` 上限不变、并发不超 `assemble_concurrency`、瞬时错误重试后成功、确定性错误立即失败（不重试）、解密只调用一次、状态回写仅发生在重试耗尽后
- [ ] 配置默认值（concurrency=4 / retries=2 / backoff=200）在 `LoaderPhaseFinalize` 可解析且 `enable_mcp` 复制到 `McpRuntimeConfig`
- [ ] 多 server 场景首 turn 端到端装配成功（fake server × N，验证并发收敛）