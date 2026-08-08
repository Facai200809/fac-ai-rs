# 步骤 4：McpTool 适配器（Tool trait 实现）

> 文件：`src/agent/external/mcp/tool.rs`
> 依赖：[步骤 3](./03-rmcp-client.md)

---

## 目标

将远端工具适配为本地 `Tool` trait 实现——`McpTool` 直通远端 name/description/schema，`call` 转发 `tools/call`，让 LoopEngine 的调度、hook 审计、超时防线零改造覆盖 MCP 工具。

---

## 模块结构

```
src/agent/external/mcp/
├── mod.rs       ← 登记 pub mod tool;
└── tool.rs      ← 新增：McpTool
```

---

## 核心定义

### agent/external/mcp/tool.rs

```rust
//! MCP 工具适配器——实现 Tool trait，转发到远端 server。

use std::sync::Arc;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

/// 远端工具适配器（一工具一实例，共享同一连接）
pub struct McpTool {
    /// 远端工具名
    name: String,
    /// 远端工具描述
    description: String,
    /// 参数 JSON Schema（tools/list 直通）
    schema: serde_json::Value,
    /// 共享连接（Arc：同一 server 的多工具共用会话）
    connection: Arc<McpConnection>,
}

impl McpTool {
    /// 由 tools/list 项 + 共享连接构造
    pub fn new(
        remote: &RemoteTool,
        connection: Arc<McpConnection>,
    ) -> Self { { ... } }
}

#[async_trait::async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str { &self.name }

    fn description(&self) -> &str { &self.description }

    fn schema(&self) -> serde_json::Value { self.schema.clone() }

    // read_only 不覆盖：默认 false（MCP 无只读声明，保守串行，对齐设计文档 §4.3）

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        // 1. 转发 tools/call（受 tool-timeout-secs 约束，超时由 client 层处理）
        // 2. 成功 → ToolResult::ok(&ctx.session_id, text)
        //    （tool_use_id 取自 ctx.session_id，与内置工具一致；
        //     execute_single_tool 不覆盖工具返回的 tool_use_id）
        // 3. 协议 is_error → ToolResult::error(&ctx.session_id, ...)
        // 4. 网络/超时错误 → ToolResult::error(&ctx.session_id, ...)（含可读原因，模型可自我修正）
        { ... }
    }
}
```

---

## 调用关系

```
装配（步骤 5）
    ▼ 每个 RemoteTool 一个实例
McpTool::new(remote, connection)
    ▼
registry.register(Arc::new(mcp_tool))        // 进入 ToolRegistry
    ▼
LoopEngine dispatch（既有路径，零改造）
    ▼
execute_single_tool → McpTool::call
    ├─ PreToolUse / PostToolUse hook（既有管线自动覆盖）
    ├─ tools/call 转发远端
    └─ ToolResult（成功/错误/挂起语义对齐既有工具）
```

---

## 设计要点

1. **复用既有 `Tool` trait 而非自建接口**：MCP 工具与内置工具在调度侧完全同构（registry 注释"统一工具接口——内置工具、MCP 工具、A2A agent 都实现此 trait"，src/agent/tool/trait.rs:43）——零新增调度路径，hook/审计/超时/并行策略全部复用。
2. **`read_only` 不覆盖**：MCP 协议工具描述不携带只读语义，保守按可变工具串行执行——避免并行调度引入远端状态竞争（对齐设计文档 §4.3）。
3. **连接 Arc 共享**：同一 server 的工具共享 `McpConnection`（多工具复用同一会话与 HTTP 连接），避免每工具一个连接。
4. **错误语义对齐**：远端 `isError` 与网络错误都映射 `ToolResult::error`（`is_error = true`，不中断 loop，模型自我修正——coding-rule §10 语义），与内置工具失败路径一致。
5. **schema 直通**：`tools/list` 返回的 inputSchema 就是 JSON Schema，直通 `Tool::schema`——不重写、不转换，避免 schema 漂移。
6. **不处理挂起**：`McpTool` 不产生 `suspended` 信号（远端工具无 HITL 语义）；挂起仅保留给 `ask_user`（coding-rule §10.2）。

---

## 验收

- [ ] `cargo test mcp_tool`：`test/unit/mcp.rs` 中 `McpTool` 用例——name/description/schema 直通、call 成功映射 `ToolResult::ok`、远端 is_error 映射 `ToolResult::error`、错误含可读原因
- [ ] mock server 用例：对测试内嵌的 mock MCP server 完成真实 tools/call 往返
