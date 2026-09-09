# 步骤 1：McpTransport 三态传输枚举 + schema/store 升级

> 文件：`src/shared/schema/mcp.rs`、`src/agent/external/mcp/store.rs`、`src/shared/models/agent.rs`（文档注释）
> 依赖：无（基础类型先行）

---

## 目标

把 `McpServerMeta.transport` 从弱类型的 `String` 升级为三态枚举 `McpTransport { Auto | StreamableHttp | Sse }`，作为「按存储值强制分派」的唯一事实源（评审决策 1）。DB 列保持 `String`，经 `to_db_str` / `from_db_str` 互转，存量数据零迁移、未知值兜底 `Auto`（探测自愈）。

---

## 模块结构

```
src/shared/schema/mcp.rs                        ← 三态 McpTransport 枚举；McpServerMeta.transport 改类型
src/agent/external/mcp/store.rs                 ← model_to_meta / meta_to_active 做三态 ↔ 字符串互转
src/agent/external/agentdef/store.rs            ← model_to_mcp_meta（agent 绑定）transport 三态适配
src/gateway/handler/business/agent.rs           ← model_to_mcp_meta（get_def 只读视图）transport 三态适配
src/cli/mcp.rs                                  ← add 构造点 transport 临时占位 McpTransport（步骤 6 增强语义）
src/test/unit/mcp.rs                            ← fixture 构造点 transport 三态适配
src/shared/models/agent.rs                      ← transport 列文档注释补充三态取值说明
```

---

## 核心定义

### shared/schema/mcp.rs

```rust
/// MCP 传输形式（ADR-041：多传输；MR 评审决策——按存储值强制分派）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    /// 自动探测（运行时 GET 分类；默认，兼容存量未知值）
    #[default]
    Auto,
    /// Streamable HTTP（POST 驱动，强制，不探测）
    StreamableHttp,
    /// legacy SSE（GET 事件流 + POST 消息端点，强制，不探测）
    Sse,
}

impl McpTransport {
    /// 序列化为 DB 存储字符串（与 agent_mcp_servers.transport 列对齐）
    pub fn to_db_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::StreamableHttp => "streamable_http",
            Self::Sse => "sse",
        }
    }

    /// 从 DB 字符串解析（未知值兜底 Auto——运行时探测自愈，兼容存量数据）
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "sse" => Self::Sse,
            "streamable_http" => Self::StreamableHttp,
            _ => Self::Auto, // "auto" 及一切未知值 → 探测
        }
    }
}
```

`McpServerMeta.transport` 字段类型变更：

```rust
pub struct McpServerMeta {
    // ... 其余字段不变
    /// 传输形式（三态：auto | streamable_http | sse，ADR-041 按存储值强制分派）
    pub transport: McpTransport,
    // ...
}
```

> `McpApiDTO.transport` **保持 `String`**（对外 API 稳定，输出用 `to_db_str()`）；DTO→schema 仅在需要时经 `from_db_str` 还原。避免 API 契约无谓抖动。

### agent/external/mcp/store.rs

```rust
fn model_to_meta(m: &agent_mcp_server::Model) -> McpServerMeta {
    McpServerMeta {
        // ...
        transport: McpTransport::from_db_str(&m.transport),
        // ...
    }
}

fn meta_to_active(tenant_id: i64, meta: &McpServerMeta) -> agent_mcp_server::ActiveModel {
    agent_mcp_server::ActiveModel {
        // ...
        transport: Set(meta.transport.to_db_str().to_string()),
        // ...
    }
}
```

> 同步更新 `upsert_server` 的更新分支（[store.rs:98](<../../../src/agent/external/mcp/store.rs#L98>) `active.transport = Set(meta.transport.clone())` → `Set(meta.transport.to_db_str().to_string())`）。

### 其余 `McpServerMeta` 构造点同步（枚举化的编译闭环）

`transport` 由 `String` → `McpTransport` 后，全仓 **5 处** `McpServerMeta { transport: ... }` 构造点须**本步骤一次性**类型适配（Rust 强类型下，任何一处未同步都会使 `cargo check` 失败，无法拆到后续步骤再补）：

| 构造点 | 位置 | 原赋值 | 改后 |
|--------|------|--------|------|
| `model_to_meta`（agent 装配） | [store.rs:25](<../../../src/agent/external/mcp/store.rs#L25>) | `m.transport.clone()` | `McpTransport::from_db_str(&m.transport)` |
| `model_to_mcp_meta`（agent 绑定） | [agentdef/store.rs:139](<../../../src/agent/external/agentdef/store.rs#L139>) | `m.transport.clone()` | `McpTransport::from_db_str(&m.transport)` |
| `model_to_mcp_meta`（gateway 只读视图） | [agent.rs:825](<../../../src/gateway/handler/business/agent.rs#L825>) | `m.transport.clone()` | `McpTransport::from_db_str(&m.transport)` |
| CLI add | [cli/mcp.rs:140](<../../../src/cli/mcp.rs#L140>) | `"streamable_http".to_string()` | `McpTransport::StreamableHttp`（语义占位，步骤 6 才接 `parse_transport`） |
| 测试 fixture | [test/unit/mcp.rs:90](<../../../src/test/unit/mcp.rs#L90>) | `"streamable_http".to_string()` | `McpTransport::StreamableHttp` |

后两处（CLI / 测试）的**最终语义**分别在步骤 6 / 7 注入，但**类型适配在本步骤完成**，保证每个步骤的 `cargo check` 都绿。

---

## 调用关系

```
DB 行（transport: String ∈ {"auto","streamable_http","sse"}）
   ▲ to_db_str / from_db_str ▼
McpServerMeta（transport: McpTransport）
   ├─ store::list_servers / upsert_server 使用
   ├─ agent 装配 assemble_server → 按 transport 强制分派（步骤 3）
   └─ cli / gateway 管理路径写入（步骤 6）
```

---

## 设计要点

1. **三态而非二态（评审决策 1）**：`Auto` 是「运行时探测」的落库态，`StreamableHttp`/`Sse` 是「强制指定」态。缺 `Auto` 就无法表达「用户没指定、让系统探测」，`--transport` 默认也就无从落地。
2. **`#[default] Auto` + `from_db_str` 未知值兜底 Auto**：对比旧方案「兜底 StreamableHttp」，兜底 Auto 让所有未知/缺失值走探测，legacy SSE 服务即便历史误存也能被探测自愈（除非存量明确是 `streamable_http`，则按存储值强制走 Streamable HTTP——评审决策点出的迁移边界）。
3. **枚举放 shared/schema**：`McpServerMeta` 被 agent / cli / gateway 三方共用（与 `McpAuthType`、`McpServerStatus` 同层同范式），放 shared 才不破依赖方向（ARCHITECTURE §3.2 红线）。
4. **DB 列保持 String**：`entity_base_with_tenant!` 已定义列类型 String（[agent.rs:168](<../../../src/shared/models/agent.rs#L168>)），强类型化只在 schema 层映射，**无需迁移**。
5. **`McpApiDTO.transport` 不升枚举（复用决策树记录）**：对外 DTO 用字符串更稳，枚举仅作内部领域事实源；避免为「一致性」让 API 契约抖动（coding-rule §8）。
6. **枚举化的编译闭环一次性关齐**：`McpServerMeta` 被 agent 装配、agent 绑定、gateway 只读视图、CLI、测试 5 处共同构造；类型变更属「改一即改全」，故三态适配集中在步骤 1 收口，后续步骤只改语义不改类型，规避「步骤 1 后 cargo check 长期红灯」。

---

## 验收

- [ ] `cargo check` 通过（枚举 + 全仓 5 处 `McpServerMeta` 构造点类型适配编译无错）
- [ ] `cargo test mcp` 通过：`McpTransport::from_db_str`（`"sse"→Sse`、`"streamable_http"→StreamableHttp`、`"auto"→Auto`、`""/未知值→Auto`）、`to_db_str` 往返