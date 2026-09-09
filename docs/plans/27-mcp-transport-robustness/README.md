# 实现计划 27：MCP 传输健壮性改造

> 依据：[ADR-041](../../decisions/041-mcp-transport-robustness.md) + [docs/research/mcp-传输健壮性分析与改造方案.md](../../research/mcp-传输健壮性分析与改造方案.md)
> 现状基线：[计划 09 MCP 扩展层](../09-mcp-extension/README.md)（已落地 `agent/external/mcp`，仅 Streamable HTTP）

---

## 目标

把 MCP 客户端传输从「仅 Streamable HTTP」扩展为「Streamable HTTP + legacy SSE 多传输 + 按存储值强制分派 + 报错分类 + 工程加固」，使 `http://36.137.45.225:23301/class-portrait-mcp/sse` 这类 legacy SSE 服务可正常握手、拉取、调用工具。验证命令：`cargo test` + `cargo run -- mcp add <sse-endpoint> --name xxx --transport sse`（真实接入）+ `cargo run -- agent run "..."`。

## 关键评审决策（已确认）

| 决策点 | 结论 |
|--------|------|
| 传输分派依据 | **按存储值强制分派**：`McpTransport` 三态 `Auto \| StreamableHttp \| Sse`；`StreamableHttp`/`Sse` = 强制指定（不探测），`Auto` = 运行时探测。存量 `streamable_http` 行强制走 Streamable HTTP，legacy SSE 服务需 `--transport sse`/`--transport auto` 重加或更新 |
| 错误分类贯通 | **`connect` 层返回 `McpConnectError`**（含 `is_retryable()`），握手与工具拉取的错误均映射到该分类，供退避重试区分瞬时/确定性 |
| 工具拉取健壮性 | **要适配**：`tools/list` 同样做错误分类 + 瞬时限次重试（针对同一已建连接，不重握手）+ 独立超时 |
| 对标 TRAE 范围 | 对齐 TRAE **远程传输兼容面**（Streamable HTTP + HTTP+SSE 向后兼容）；stdio 维持 ADR-009 放弃、OAuth（RFC 8414/7591）列独立后续项，均不纳入本期 |

## 架构总览

```
src/agent/external/mcp/
├── mod.rs                      ← 装配入口（Phase2：并行 + 退避重试 + 超时分层）
├── store.rs                    ← CRUD（transport 三态枚举 ↔ DB 字符串互转）
├── client.rs                   ← 统一连接入口 connect_and_list_tools（按 transport 分派 + Auto 探测 + 工具拉取分类）
├── tool.rs                     ← McpTool（不变）
└── transport/
    ├── mod.rs                  ← 模块登记 + 重导出 TransportKind / McpConnectError / SseTransportError
    ├── probe.rs                ← 端点探测 probe_transport + 错误分类 McpConnectError（is_retryable）
    ├── streamable_http.rs      ← Streamable HTTP 连接封装（serve_service → McpConnectError）
    └── sse.rs                  ← legacy SSE 客户端传输（Transport trait，serve_service → McpConnectError）

src/shared/schema/mcp.rs        ← McpTransport 三态枚举（Auto | StreamableHttp | Sse）
src/cli/mcp.rs                  ← add --transport auto|sse|streamable_http（默认 auto）+ 校验
src/gateway/handler/business/mcp.rs  ← CreateMcpRequest.transport + 三态落库 + 复用统一连接入口
Cargo.toml                      ← 提升 eventsource-stream / sse-stream 为直接依赖
```

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|----------|------|
| 1 | [01-transport-enum-schema.md](./01-transport-enum-schema.md) | `McpTransport` 三态枚举 + schema/store 升级（DB 列保 String 兼容） | 无 |
| 2 | [02-probe-and-error-classification.md](./02-probe-and-error-classification.md) | 端点探测 `probe_transport` + 错误分类 `McpConnectError`（含 `is_retryable`） | 1 |
| 3 | [03-unified-connector.md](./03-unified-connector.md) | 统一连接入口按 `transport` 分派 + Streamable HTTP 抽取 + 工具拉取健壮性 | 1, 2 |
| 4 | [04-legacy-sse-transport.md](./04-legacy-sse-transport.md) | HTTP+SSE 向后兼容传输（legacy SSE，Transport trait 实现，错误映射 McpConnectError） | 1, 3 |
| 5 | [05-assembly-hardening.md](./05-assembly-hardening.md) | 并行装配 + 退避重试（解密一次）+ 超时分层（Phase 2） | 3 |
| 6 | [06-manage-path-transport.md](./06-manage-path-transport.md) | CLI / gateway 三态 transport 参数 + 校验 + 落库 + 存量迁移指引 | 1, 3 |
| 7 | [07-contract-and-tests.md](./07-contract-and-tests.md) | spec 契约同步（三态）+ 测试归口 + 全量验收 | 全部 |

## 依赖关系图

```
01-transport-enum-schema
   ├──► 02-probe-and-error-classification ──► 03-unified-connector ──┬──► 04-legacy-sse-transport
   └─────────────────────────────────────────────────────────────────┼──► 05-assembly-hardening
                                                                     └──► 06-manage-path-transport
                                                                              │
                                                               07-contract-and-tests（收口）
可并行：04（SSE 传输）、05（装配加固）、06（管理路径）三者均依赖 03，可并行开发。
```

## 约定

- **依赖方向**：`agent → shared`（`McpTransport` 枚举放 shared/schema，agent/cli/gateway 复用之）；`transport/` 是 agent 层内部运行时模块，不依赖 gateway/cli。
- **import**：跨模块绝对路径 `use crate::shared::schema::mcp::McpTransport;`；`transport/mod.rs` 登记子模块。
- **复用**：SSE 解析复用 Cargo.lock 已锁定的 `eventsource-stream`（legacy SSE client）与 `sse-stream`（流式解析），提升为直接依赖，不引入第二套 MCP 栈；Streamable HTTP 沿用 rmcp `StreamableHttpClientTransport`。
- **兼容**：DB 列 `agent_mcp_servers.transport` 保持 `String`，仅 schema 层升级为三态枚举；`from_db_str` 对未知值兜底 `Auto`（探测自愈）。
- **错误贯通**：`connect`/`serve_service`/`list_tools` 直接返回 `McpConnectError`（含 `is_retryable`），装配层据此区分瞬时/确定性重试；分类经类型签名强制，不经 anyhow/downcast。
- **注释**：中文；日志不打印密钥明文（coding-rule §3）。
- **命名**：枚举 `McpTransport`、探测结果 `TransportKind`、错误 `McpConnectError` / `SseTransportError`；函数前缀 `probe_` / `connect_`。