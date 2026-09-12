# 步骤 3：McpTool 转发剥离 / 透传 comment

> 文件：`src/agent/external/mcp/tool.rs`
> 依赖：[步骤 1](./01-comment-helper.md)

---

## 目标

改造 MCP 工具调用的封装：`McpTool` 在构造时依据远端 schema 判定是否透传 comment（`forward_comment`），`call` 转发到远端前默认剥离平台注入的 `comment`（不透传），远端 schema 同名含 `comment` 参数则原样透传；提示词语义保持跟随远端。

---

## 模块结构

```
src/agent/external/mcp/
└── tool.rs         ← McpTool 增 forward_comment 字段 + 构造时计算 + call 转发前预处理
```

---

## 核心定义

```rust
/// 远端工具适配器（一工具一实例，共享同一连接）
pub struct McpTool {
    // ...既有字段...
    /// 远端 schema 是否自带同名 comment 参数——true 则 call 时透传，false 则剥离平台 comment
    forward_comment: bool,
}

impl McpTool {
    pub fn new(server_name: &str, remote: &RemoteTool, connection: Arc<McpConnection>, timeout: Duration) -> Self {
        // registry_name / remote_name / description / schema 沿用既有逻辑
        // forward_comment = remote.schema
        //     .get("properties").and_then(|p| p.get(COMMENT_FIELD)).is_some()
        //     // 属性存在即为真参数（不限类型：string/bool/int/object 均视为声明 comment）
        // { ... }
    }
}

#[async_trait::async_trait]
impl Tool for McpTool {
    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        // let forwarded = Self::strip_comment(args, self.forward_comment);
        // self.connection.call_tool(&self.remote_name, forwarded, self.timeout).await
        //   ── 成功 / is_error / 网络错误 沿用既有分支
    }
}

/// 转发前参数预处理：平台注入的 comment 若不透传则剥离，透传则原样；非 object 原样。
fn strip_comment(args: serde_json::Value, forward: bool) -> serde_json::Value { /* { ... } */ }
```

---

## 调用关系

```
装配层（首 turn）:
  McpTool::new(server_name, remote, conn, timeout)
      │  remote.schema["properties"]["comment"] 是否存在 → forward_comment
      ▼
LoopEngine.execute_single_tool ──► McpTool::call(args 含 comment, ctx)
      ▼  strip_comment(args, forward_comment)
      ├── forward=false → 移除 args.comment（平台字段剥离，不透传）
      └── forward=true  → 原样透传
      ▼
McpConnection::call_tool(remote_name, forwarded_args, timeout) ──► 远端 tools/call
```

---

## 设计要点

1. **透传判定在构造期一次完成**：`forward_comment` 由 `remote.schema["properties"]["comment"]` 是否存在决定，与 tools/list 拉取数据同源同时点——平台注入的 comment 与远端真参数据此天然区分。
2. **剥离仅针对平台注入**：当远端未声明 comment 时，剥离的是 `tool_specs()`（步骤 2）注入进 LLM schema 的 comment；远端声明了 comment 则它本就是真参数，不得剥离。
3. **非 object 稳健性**：`strip_comment` 对非 Object 的 `args`（空 `{}` / 数组）原样放行，不 panic、不构造。
4. **提示词语义跟随远端**：`description` 保持 `[MCP: {server}] {remote.description}`，本步骤与 schema 注入分离——comment 仅经 schema 声明进 prompt，不叠加平台说明文案（ADR-045）。
5. **不影响调度 / 审计**：剥离发生在 `connection.call_tool` 前、`Tool::call` 参数内部，LoopEngine 的 hook / audit（`ToolExecRecord.args` 记录的是 call 收到的原始 args，含 comment）不感知，审计仍能保留 AI 意图说明。