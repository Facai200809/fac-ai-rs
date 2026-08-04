# 步骤 8：基础内置工具集

> 文件：`src/agent/tool/builtin/{data,http,search,memory,control}.rs`
> 依赖：[步骤 1](./01-core-types.md)（Tool trait）、[步骤 2](./02-tool-registry.md)（注册）

---

## 目标

实现方案决策工具表中除 `run_script` 外的其余内置原子工具。这些工具与 ScriptTool 一起注册到 ToolRegistry，构成 agent 的完整工具能力。

---

## 模块结构

```
src/agent/tool/builtin/
├── mod.rs          ← 模块登记 + 统一注册函数 register_builtin_tools()
├── script/         ← 步骤 7（已完成，多文件模块）
├── data.rs         ← read_data / write_data
├── http.rs         ← http_request
├── search.rs       ← web_search / web_fetch
├── memory.rs       ← memory_read / memory_write
└── control.rs      ← finish / ask_user
```

---

## 8.1 tool/builtin/mod.rs：统一注册

```rust
//! 内置工具模块

pub mod script;
pub mod data;
pub mod http;
pub mod search;
pub mod memory;
pub mod control;

use crate::agent::tool::ToolRegistry;
use std::sync::Arc;

/// 注册全部内置工具到 Registry
///
/// 在 agent 启动时调用一次，后续 MCP/A2A 工具在此之后追加注册。
///
/// 注意：workspace 不再在构造时传入，而是运行时从 ToolContext.workspace
/// 动态获取（每个 conversation 独立隔离）。
pub fn register_builtin_tools(
    registry: &mut ToolRegistry,
    deno_path: &Path,
) {
    // 脚本运行时（步骤 7，workspace 从 ctx 动态获取）
    registry.register(Arc::new(
        script::ScriptTool::new(deno_path.to_path_buf())
    ));

    // 数据读写（workspace 从 ctx 动态获取）
    registry.register(Arc::new(data::ReadDataTool));
    registry.register(Arc::new(data::WriteDataTool));

    // 网络
    registry.register(Arc::new(http::HttpRequestTool::new()));

    // 检索
    registry.register(Arc::new(search::WebSearchTool::new()));
    registry.register(Arc::new(search::WebFetchTool::new()));

    // 记忆（身份信息从 ctx 动态获取）
    registry.register(Arc::new(memory::MemoryReadTool));
    registry.register(Arc::new(memory::MemoryWriteTool));

    // 控制
    registry.register(Arc::new(control::FinishTool::new()));
    registry.register(Arc::new(control::AskUserTool::new()));
}
```

---

## 8.2 数据工具（data.rs）

### 定位

沙箱内的 key-value + 文件读写。区别于 `run_script`（处理大数据计算），data 工具是轻量的结构化存取，用于 agent 在工具间传递中间结果。

```rust
/// 读取沙箱数据（key-value 或文件）
///
/// workspace 从 ToolContext 动态获取（per-conversation 隔离）
pub struct ReadDataTool;

#[async_trait]
impl Tool for ReadDataTool {
    fn name(&self) -> &str { "read_data" }
    fn description(&self) -> &str {
        "读取 workspace 内的数据文件。支持 JSON/CSV/文本格式。"
    }
    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "workspace 内的相对路径" }
            },
            "required": ["path"]
        })
    }
    fn read_only(&self) -> bool { true }   // 只读，可并行

    async fn call(&self, args, ctx) -> ToolResult {
        let path = args["path"].as_str()?;
        let full = ctx.workspace.join(path);

        // 路径边界检查（防 ../ 穿越）
        if !full.starts_with(&ctx.workspace) {
            return ToolResult::error("路径越界");
        }

        match tokio::fs::read_to_string(&full).await {
            Ok(content) => {
                // 大文件截断（超过 10KB 截断并提示）
                let truncated = truncate_if_large(&content, 10240);
                ToolResult::ok(truncated)
            }
            Err(e) => ToolResult::error(format!("读取失败：{e}")),
        }
    }
}

/// 写入数据到沙箱
/// workspace 从 ToolContext 动态获取
pub struct WriteDataTool;
// read_only = false（串行），路径边界检查同理用 ctx.workspace
```

### 设计要点
- `read_data` 是 `read_only = true`，可并行
- `write_data` 是 `read_only = false`，串行
- 路径边界检查：规范化后必须以 ctx.workspace 开头，防 `../` 穿越
- 大文件截断：防止把 100MB 文件全量塞回 prompt

---

## 8.3 网络工具（http.rs）

```rust
/// 受限 HTTP 请求
pub struct HttpRequestTool {
    /// 网络出口白名单域名
    allowed_domains: Vec<String>,
}

#[async_trait]
impl Tool for HttpRequestTool {
    fn name(&self) -> &str { "http_request" }
    fn description(&self) -> &str {
        "发起 HTTP 请求（GET/POST/PUT/DELETE）。仅限白名单域名。"
    }
    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "method": { "type": "string", "enum": ["GET", "POST", "PUT", "DELETE"] },
                "url": { "type": "string" },
                "headers": { "type": "object" },
                "body": { "type": "string" }
            },
            "required": ["method", "url"]
        })
    }
    fn read_only(&self) -> bool { false }  // POST/PUT 有副作用，串行

    async fn call(&self, args, ctx) -> ToolResult {
        let url = args["url"].as_str()?;

        // 域名白名单校验
        if !self.is_domain_allowed(url) {
            return ToolResult::error(format!("域名不在白名单：{url}"));
        }

        // 发起请求（用 reqwest）
        // 超时限制：从 ctx 或配置取
        // 响应截断：body 超过 10KB 截断
    }
}
```

---

## 8.4 检索工具（search.rs）

### WebSearchTool

```rust
/// Web 搜索
pub struct WebSearchTool { /* 搜索 API 配置 */ }

impl Tool for WebSearchTool {
    fn name(&self) -> &str { "web_search" }
    fn description(&self) -> &str {
        "搜索互联网获取最新信息。返回搜索结果摘要列表。"
    }
    fn read_only(&self) -> bool { true }   // 搜索只读，可并行
    // schema: { query: string, max_results?: number }
    // 实现：调用搜索 API（Tavily / Serper / SerpAPI 等）
}
```

### WebFetchTool

```rust
/// 抓取网页内容
pub struct WebFetchTool;

impl Tool for WebFetchTool {
    fn name(&self) -> &str { "web_fetch" }
    fn description(&self) -> &str {
        "抓取指定 URL 的网页内容，返回纯文本（去除 HTML 标签）。"
    }
    fn read_only(&self) -> bool { true }   // 抓取只读，可并行
    // schema: { url: string }
    // 实现：reqwest GET → html2text 提取正文 → 截断
}
```

---

## 8.5 记忆工具（memory.rs）

### 定位

跨会话持久记忆。agent 可以主动写入和读取记忆，用于长期任务上下文保持。

Memory 工具通过 `ToolContext` 携带的身份信息（`conversation_id` / `tenant_id` / `user_id`）操作 memory DB，调 shared 层的 `ConversationContext` 高层函数（见[步骤 4](./04-session-context.md)）：

- **hot 层**（当前会话临时态）：通过 `conversation_id` 读写
- **cold/warm 层**（长期用户画像/近期会话摘要）：通过 `user_id`（agent 层只读，不直接写入）

```rust
use crate::shared::db::agent_store::ConversationContext;

/// 读取记忆
///
/// 从 mem_hot 表读取当前会话的临时态记忆。
/// conversation_id = None 时返回空结果（纯内存模式）。
pub struct MemoryReadTool;

impl Tool for MemoryReadTool {
    fn name(&self) -> &str { "memory_read" }
    fn description(&self) -> &str {
        "读取当前会话的临时记忆和用户偏好。用于回忆之前的上下文。"
    }
    fn read_only(&self) -> bool { true }   // 读记忆只读，可并行
    // schema: { key?: string }（无 key 则返回当前会话全部记忆摘要）
    // 实现：根据 ctx.conversation_id 查 mem_hot 表
    //       conversation_id = None 时返回空结果
}

/// 写入记忆
///
/// 写入 mem_hot 表（当前会话临时态）。
/// 长期记忆（cold/warm）由 LoopEngine 在对话结束后自动提炼，不通过工具写入。
pub struct MemoryWriteTool;

impl Tool for MemoryWriteTool {
    fn name(&self) -> &str { "memory_write" }
    fn description(&self) -> &str {
        "写入会话级临时记忆。用于记录当前任务的重要中间信息。"
    }
    fn read_only(&self) -> bool { false }  // 写入，串行
    // schema: { key: string, value: string }
    // 实现：根据 ctx.conversation_id + ctx.tenant_id 写 mem_hot 表
    //       conversation_id = None 时跳过写入（纯内存模式）
}
```

> memory 工具不直接操作 sea-orm，而是通过 `ConversationContext` 的方法（`save_memory` 等）间接写入。纯内存模式（`conversation_id = None`）时所有 memory 操作降级为空读/跳过。详见[步骤 4 agent_store 设计](./04-session-context.md)。

---

## 8.6 控制工具（control.rs）

### FinishTool

```rust
/// 终止循环——agent 完成任务时调用
pub struct FinishTool;

impl Tool for FinishTool {
    fn name(&self) -> &str { "finish" }
    fn description(&self) -> &str {
        "任务完成时调用此工具。提供最终输出。调用后 loop 终止。"
    }
    fn read_only(&self) -> bool { false }

    async fn call(&self, args, ctx) -> ToolResult {
        // 特殊处理：LoopEngine 检测到 finish 工具调用时直接终止循环
        // 此处返回的内容作为最终输出
        let summary = args["summary"].as_str().unwrap_or("");
        ToolResult::ok(&ctx.session_id, format!("__FINISH__:{summary}"))
        // LoopEngine 检查结果是否以 __FINISH__ 开头来判断终止
        // （或更优雅的方式：Tool 定义一个 fn is_terminal() -> bool）
    }
}
```

### AskUserTool

```rust
/// 请求用户输入——需要人工补充信息时调用
pub struct AskUserTool;

impl Tool for AskTool {
    fn name(&self) -> &str { "ask_user" }
    fn description(&self) -> &str {
        "当缺少必要信息时，向用户提问。调用后 loop 暂停等待用户回答。"
    }
    fn read_only(&self) -> bool { false }

    async fn call(&self, args, ctx) -> ToolResult {
        let question = args["question"].as_str()?;
        // 当前阶段（CLI）：打印问题到终端，等待 stdin 输入
        // 未来（API 场景）：返回特殊状态，由上层 API 返回前端等待用户回答
    }
}
```

---

## 8.7 终止工具的处理机制

`finish` 和 `ask_user` 是特殊的控制工具，它们不只是返回数据，还影响 loop 行为。有两种设计方案：

### 方案 A：特殊标记（简单）

ToolResult 用特殊前缀标记（如 `__FINISH__:`），LoopEngine 在 dispatch 后检查结果是否含此标记。

### 方案 B：Tool trait 扩展（推荐）

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    // ... 其他方法 ...

    /// 是否为终止工具——调用后 LoopEngine 应终止循环
    fn is_terminal(&self) -> bool { false }
}
```

LoopEngine 在 dispatch 后检查：

```rust
if tool.is_terminal() {
    // 提取最终输出，跳出循环
    break;
}
```

**推荐方案 B**：语义更清晰，不依赖魔法字符串。`FinishTool` 和 `AskUserTool` 重写 `is_terminal() -> true`。

---

## 8.8 工具总览（最终注册表）

| 工具 | 模块 | read_only | terminal | 说明 |
|------|------|:-:|:-:|------|
| `run_script` | script.rs | ✗ | | Deno 脚本执行 |
| `read_data` | data.rs | ✓ | | 读 workspace 文件 |
| `write_data` | data.rs | ✗ | | 写 workspace 文件 |
| `http_request` | http.rs | ✗ | | 受限 HTTP 调用 |
| `web_search` | search.rs | ✓ | | 网络搜索 |
| `web_fetch` | search.rs | ✓ | | 抓取网页内容 |
| `memory_read` | memory.rs | ✓ | | 读持久记忆 |
| `memory_write` | memory.rs | ✗ | | 写持久记忆 |
| `finish` | control.rs | ✗ | ✓ | 终止循环 |
| `ask_user` | control.rs | ✗ | ✓ | 请求用户输入 |

---

## 8.9 设计要点

1. **工具尽量轻量**：每个工具只做一件事，复杂逻辑由 agent 组合多个工具调用完成（或直接用 `run_script`）。

2. **read_only 严格区分**：只有真正不改状态的工具才标 `true`。HTTP GET 是只读但 POST 不是——为简化，`http_request` 统一标 `false`（因为 method 参数决定副作用）。

3. **memory 工具接 DB**：通过 `ConversationContext` 的 `save_memory` 等高层函数操作 memory 表，不直接操作 sea-orm。纯内存模式时降级为空操作。详见[步骤 4](./04-session-context.md)。

4. **web_search / web_fetch 需要外部 API key**：从 `AppConfig` 读取。当前 AppConfig 还没有搜索相关配置，需要在步骤 9 集成时补上。

5. **所有工具都实现 isError 而非 panic**：参数缺失、路径不存在、网络超时等全部返回 `ToolResult::error()`，让 agent 自我修正。
