# 步骤 6：管理路径三态 transport 参数 + 校验 + 握手收敛（CLI / gateway）

> 文件：`src/cli/mcp.rs`、`src/gateway/handler/business/mcp.rs`、`src/shared/schema/mcp.rs`（DTO）
> 依赖：[步骤 1](./01-transport-enum-schema.md)（三态枚举）、[步骤 3](./03-unified-connector.md)（统一连接入口）

---

## 目标

让用户可显式指定 MCP 传输形态（`auto | streamable_http | sse`），在两个管理入口校验与落库三态枚举；并**收敛 gateway 的重复握手**（`test_mcp_connection` 改为复用 `connect_and_list_tools`），消除 agent 运行时与 gateway 的并行握手逻辑。CLI 已复用 `connect_and_list_tools`（[cli/mcp.rs:201,249](<../../../src/cli/mcp.rs#L201>)、[249](<../../../src/cli/mcp.rs#L249>)），仅需补 transport 参数。

---

## 模块结构

```
src/cli/mcp.rs                        ← Add --transport 参数 + parse_transport + 调用点补 transport
src/gateway/handler/business/mcp.rs   ← CreateMcpRequest.transport + 落库 + test_mcp_connection 收敛
src/shared/schema/mcp.rs              ← CreateMcpRequest 增 transport 可选字段
```

---

## 核心定义

### shared/schema/mcp.rs（DTO 扩展）

```rust
pub struct CreateMcpRequest {
    pub name: String,
    pub endpoint: String,
    pub description: Option<String>,
    pub auth_type: Option<String>,
    pub auth_secret: Option<String>,
    /// 新增：传输形式 Optional；None = auto（运行时探测）。合法：auto/streamable_http/sse
    pub transport: Option<String>,
}
```

### cli/mcp.rs

```rust
McpSubCommand::Add {
    // ... 既有字段（endpoint/name/description/auth_type/auth_secret/yes/tenant_id）
    /// 传输形式：auto | streamable_http | sse（默认 auto = 运行时探测）
    #[arg(long, default_value = "auto")]
    transport: String,
    // ...
}
```

三态解析（**auto → `McpTransport::Auto`**，修正非三态写法）：

```rust
/// 解析传输参数：auto / streamable_http / sse → McpTransport
fn parse_transport(s: &str) -> anyhow::Result<McpTransport> {
    match s.to_lowercase().as_str() {
        "auto" => Ok(McpTransport::Auto),
        "streamable_http" | "streamable-http" => Ok(McpTransport::StreamableHttp),
        "sse" => Ok(McpTransport::Sse),
        _ => anyhow::bail!("不支持的传输形式：{s}（可选 auto / streamable_http / sse）"),
    }
}
```

落库（[cli/mcp.rs:140](<../../../src/cli/mcp.rs#L140>) 原硬编码 `"streamable_http"`）：

```rust
let transport_kind = parse_transport(&transport)?;
let meta = McpServerMeta {
    // ...
    transport: transport_kind, // McpTransport 三态（落库经 store::meta_to_active 转 to_db_str）
    // ...
};
```

调用点补 `transport` 参数：
- [cli/mcp.rs:201](<../../../src/cli/mcp.rs#L201>)（Inspect 重新握手）：`connect_and_list_tools(name, &meta.endpoint, meta.transport, secret, timeout)`（`meta` 从 DB 读出，含三态 transport）
- [cli/mcp.rs:249](<../../../src/cli/mcp.rs#L249>)（confirm_and_add 连接测试）：`connect_and_list_tools(&meta.name, &meta.endpoint, meta.transport, auth_secret, timeout)`

### gateway/handler/business/mcp.rs

```rust
// create_server：解析 transport（缺省 auto）→ 落库三态
let transport = parse_transport(body.transport.as_deref().unwrap_or("auto"))?;
// 连接测试传入 transport（test_mcp_connection 收敛后）
let tools = test_mcp_connection(&body.name, &body.endpoint, transport, plain_secret, timeout)
    .await
    .map_err(|e| ApiError::Validation(format!("连接测试失败: {e}")))?;
// 落库（[mcp.rs:233](<../../../src/gateway/handler/business/mcp.rs#L233>) 原硬编码 "streamable_http"）
transport: Set(transport.to_db_str().into()),
```

`test_mcp_connection` 删除自研握手（原 [mcp.rs:468-519](<../../../src/gateway/handler/business/mcp.rs#L468-L519>) 里的 `StreamableHttpClientTransport` 构造 + `serve` + `list_all_tools`），改复用统一入口：

```rust
/// 一次性连接测试（握手 + tools/list），复用 agent 层统一入口，connection 用后即弃
async fn test_mcp_connection(
    name: &str,
    endpoint: &str,
    transport: McpTransport,
    auth_secret: Option<&str>,
    timeout: Duration,
) -> anyhow::Result<Vec<McpToolInfo>> {
    let (_connection, remote_tools) =
        crate::agent::external::mcp::client::connect_and_list_tools(
            name, endpoint, transport, auth_secret, timeout).await?;
    // remote_tools → Vec<McpToolInfo> 映射（name / description / input_schema 一对一）
    Ok(remote_tools.into_iter().map(|t| McpToolInfo {
        name: t.name,
        description: t.description.unwrap_or_default(),
        input_schema: Some(t.schema),
    }).collect())
}
```

---

## 调用关系

```
CLI：mas mcp add <endpoint> --name x [--transport auto|streamable_http|sse]
   └─ parse_transport → meta.transport(三态) → confirm_and_add → connect_and_list_tools(transport)

Gateway：POST /mcp/create { transport?: "auto"|"streamable_http"|"sse" }
   └─ create_server → parse_transport → test_mcp_connection → connect_and_list_tools(transport) → 落库
```

---

## 设计要点

1. **`auto` 直接落库、运行时探测（评审决策 1 落地）**：三态 `auto` 是「运行时探测」的存储值，不必在 add 时立即探测固化；落库 `auto` 让服务端传输形态变化后（下次首 turn）仍自动适应。`streamable_http`/`sse` 则作「强制指定」落库，运行时跳过探测。
2. **`parse_transport` 是唯一合法值入口，「读宽写严」**：CLI 与 gateway 各一份等价白名单；非法值（CLI bail / gateway 422）不静默兜底——写入口兜底会掩盖配置错误，与 `from_db_str` 读入口的宽容兜底（未知 → Auto）形成「读宽写严」（步骤 1 设计要点 5 呼应）。
3. **gateway 收敛重复握手（ADR-041 决策 4）**：`test_mcp_connection` 删除自研 `StreamableHttpClientTransport` 构造（与 agent 层 [client.rs](<../../../src/agent/external/mcp/client.rs>) 双份），改调统一入口；connection 不跨会话复用、用后 drop 关闭，与「连接生命周期 = 服务生命周期」一致。原注释「gateway 不调 connect_and_list_tools 因返回 McpConnection 属运行时适配器」的顾虑消除——一次性测试持有并旋即 drop 即可。
4. **DTO 向后兼容**：`CreateMcpRequest.transport` 为 `Option<String>`，缺省 None（= auto），老客户端不传不影响解析（serde 缺省 None），API 契约无破坏（coding-rule §6）。
5. **存量迁移面小**：此前 legacy SSE 服务在 add 连接测试即 405 失败、未能落库，故天然无「误存的 legacy SSE 存量」；已成功落库的 `streamable_http` 行保持强制语义不变，无需迁移。新接入 legacy SSE 服务时 `--transport sse` 或默认 `auto` 即可。

---

## 验收

- [ ] `cargo check` 通过（CLI/gateway 新字段 + 解析 + 收敛编译无错）
- [ ] `cargo test mcp_cli_transport` 通过：`parse_transport`（auto→Auto / streamable_http→StreamableHttp / sse→Sse / 非法 bail）、DTO transport 缺省解析 None
- [ ] gateway `create` 带 `transport: sse` 落库 `sse`；缺省落库 `auto`；非法值 422；`inspect` 对 SSE server 复用统一入口成功拉取工具
- [ ] gateway `test_mcp_connection` 不再构造 `StreamableHttpClientTransport`（grep 验证收敛）