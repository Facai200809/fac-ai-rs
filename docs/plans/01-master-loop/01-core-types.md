# 步骤 1：核心数据结构

> 文件：`src/agent/tool/trait.rs`（Tool trait + ToolContext + ToolSpec）
> 依赖：无（一切的基础）
>
> **消息类型（`ContentBlock` / `MessageRole` / `Message` / `ConversationHistory` /
> `ToolResult` / `ToolCall`）已在 `shared/schema/chat.rs` 定义**，agent 和 gateway 两头复用。
> 本步骤只负责 agent 侧的 Tool trait。下面列出消息类型的定义供理解，
> 但实现时从 `crate::shared::schema::chat` 引入。

---

## 目标

定义 master loop 运转所需的全部核心类型。这些类型是 loop、registry、hook、session、provider 之间的通用语言，必须最先确定。

---

## 模块结构

```
src/agent/tool/
└── trait.rs    ← Tool trait + ToolContext + ToolSpec（本步骤产出）

（消息类型已在 shared/schema/chat.rs，本步骤不产出）
```

### 现状 → 目标迁移

> ✅ **本步骤已实现**（单文件形态），实现时按以下路径迁移：
>
> | 内容 | 现状位置 | 目标位置 | 动作 |
> |------|---------|---------|------|
> | `Tool` trait + `ToolContext` | `src/agent/tool.rs` | `src/agent/tool/trait.rs` | 拆为目录模块 |
> | `ToolSpec` | `src/agent/registry.rs` | `src/agent/tool/trait.rs` | 搬入 trait.rs（与 Tool 同侧） |
>
> - `tool.rs` + `tool/` 子目录并存时，`tool.rs` 充当模块根（Rust 2018 风格），
>   在其中声明 `#[path = "trait.rs"] pub mod trait_def;` + `pub use trait_def::*;`
> - 消息类型（`ContentBlock`/`Message`/`ToolResult`/`ToolCall`/`ConversationHistory`）
>   **现状已在 `shared/schema/chat.rs`**，无需迁移，直接引用

---

## 1.1 Tool trait 与结果类型（tool/trait.rs）

> 以下 `ContentBlock` / `ToolResult` / `ToolCall` 已定义在 `shared/schema/chat.rs`，
> 此处仅作类型说明，实现时 `use crate::shared::schema::chat::{ContentBlock, ToolResult, ToolCall};`。

### ContentBlock（内容块）

LLM 消息和工具结果的内容载体，对标 Claude 的 content block 结构。

```rust
/// 消息内容块——LLM 输出和工具结果的基本单元
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type")]
pub enum ContentBlock {
    /// 纯文本
    Text { text: String },
    /// 工具调用请求（LLM 发起）
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    /// 工具执行结果（回传给 LLM）
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
}
```

### ToolResult（工具执行结果）

```rust
/// 工具执行返回的结果
#[derive(Debug, Clone)]
pub struct ToolResult {
    /// 对应的 tool_use_id（让 LLM 知道这是哪个工具调用的结果）
    pub tool_use_id: String,
    /// 返回给 LLM 的文本内容
    pub content: String,
    /// 是否为错误——true 时 loop 不中断，agent 自我修正
    pub is_error: bool,
}

impl ToolResult {
    /// 成功结果
    pub fn ok(tool_use_id: impl Into<String>, content: impl Into<String>) -> Self { ... }

    /// 可恢复错误（isError: true，不中断 loop）
    pub fn error(tool_use_id: impl Into<String>, content: impl Into<String>) -> Self { ... }
}
```

### Tool trait（统一工具接口）

```rust
/// 统一工具接口——内置工具、MCP 工具、A2A agent 都实现此 trait
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    /// 工具名称（唯一标识，LLM 用此名称发起调用）
    fn name(&self) -> &str;

    /// 工具描述（注入 LLM 的 system prompt，决定 LLM 何时调用）
    fn description(&self) -> &str;

    /// 参数 JSON Schema（LLM 据此生成调用参数）
    fn schema(&self) -> serde_json::Value;

    /// 是否只读——决定调度策略：
    /// - true  → 并行 batch 执行
    /// - false → 串行逐个执行
    fn read_only(&self) -> bool { false }

    /// 执行工具
    ///
    /// - `args`：LLM 生成的调用参数（JSON Value）
    /// - `ctx`：执行上下文（session_id、conversation_id、tenant_id、user_id、workspace 路径等）
    ///
    /// ctx 中的身份信息让 memory 等工具能按租户/用户 scope，
    /// workspace 是按 conversation 隔离的沙箱目录。详见步骤 4。
}
```

### ToolContext（工具执行上下文）

携带身份信息，让 memory 等工具无需额外参数即可知道"我是谁、为谁服务"（对齐[方案决策 2.6](../../design/master-loop-方案决策.md)）。

```rust
/// 工具执行时的运行时上下文
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// 当前 session 运行时 ID（UUID）
    pub session_id: String,

    /// 关联的 Conversation ID（雪花 ID，None 表示纯内存模式）
    pub conversation_id: Option<i64>,

    /// 租户 ID（memory / DB 相关工具按此隔离）
    pub tenant_id: i64,

    /// 发起用户 ID（memory 工具按此 scope：entity_type = "user", entity_id = user_id）
    pub user_id: i64,

    /// 隔离 workspace 路径（当前 conversation 的沙箱目录）
    pub workspace: PathBuf,

    /// 当前轮次号（用于预算追踪）
    pub turn: usize,
}
```

> **注意**：ToolContext 的身份字段（conversation_id / tenant_id / user_id）由 `Session::tool_context()` 构造时自动填充，工具实现者无需关心身份来源。

### ToolCall（解析后的工具调用，shared/schema/chat.rs）

```rust
/// 从 LLM 响应中解析出的工具调用
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: serde_json::Value,
}
```

### ToolSpec（工具规格摘要，tool/trait.rs）

```rust
/// 工具规格——传递给 LLM 的工具描述（不含执行逻辑）
/// Registry 汇总所有工具的 ToolSpec 供 Provider 注入 LLM
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
}
```

---

## 1.2 消息类型（已迁 shared/schema/chat.rs）

> 以下类型**不在 agent 层产出**，已在 `shared/schema/chat.rs` 定义。
> agent 侧用 `use crate::shared::schema::chat::{Message, MessageRole, ConversationHistory};` 引入。

### MessageRole

```rust
/// 消息角色
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    /// 工具结果消息（某些 provider 的专用角色）
    Tool,
}
```

### Message

```rust
/// 对话消息——master loop 上下文的基本单元
#[derive(Debug, Clone)]
pub struct Message {
    pub role: MessageRole,
    pub content: Vec<ContentBlock>,
}

impl Message {
    /// 用户纯文本消息
    pub fn user(text: impl Into<String>) -> Self { ... }

    /// 系统提示
    pub fn system(text: impl Into<String>) -> Self { ... }

    /// 助手纯文本消息
    pub fn assistant_text(text: impl Into<String>) -> Self { ... }

    /// 助手工具调用消息（含 ToolUse blocks）
    pub fn assistant_tool_use(tool_calls: Vec<ToolCall>) -> Self { ... }

    /// 工具结果消息
    pub fn tool_result(result: &ToolResult) -> Self { ... }
}
```

### ConversationHistory（对话历史）

```rust
/// 完整对话历史——Session 持有，每轮追加
#[derive(Debug, Clone, Default)]
pub struct ConversationHistory {
    pub messages: Vec<Message>,
}

impl ConversationHistory {
    pub fn new(system_prompt: &str) -> Self { ... }
    pub fn append(&mut self, msg: Message) { ... }
    pub fn extend(&mut self, msgs: impl IntoIterator<Item = Message>) { ... }
}
```

---

## 调用关系

```
shared/schema/chat.rs          agent/tool/trait.rs
  Message                        Tool (trait)
  ├─ ContentBlock::Text          ToolSpec
  ├─ ContentBlock::ToolUse       ToolContext
  └─ ContentBlock::ToolResult
  ToolResult / ToolCall
       ↑                              ↑
       └──────────┬───────────────────┘
                  │
          LoopEngine 使用
          Registry 存储 Tool 实现
          Provider 转换 Message ↔ genai 类型
```

---

## 设计要点

1. **Tool trait 的 `read_only()` 默认 `false`**：安全默认，只读工具显式覆盖为 `true`。
2. **ToolResult 的 `is_error` 默认 `false`**：只有可恢复的工具失败才设 `true`，让 agent 自我修正。
3. **ContentBlock 用 `#[serde(tag = "type")]`**：与 Claude/OpenAI 的 content block 结构对齐，方便序列化。
4. **Message 的 content 是 `Vec<ContentBlock>`**：一条消息可含多个块（如 Assistant 消息同时有文本和工具调用）。
5. **不引入 genai 类型**：`shared/schema/chat.rs` 和 `tool/trait.rs` 是纯领域模型，不依赖任何 provider 库。转换在 provider 层完成（步骤 5）。

6. **ToolContext 携带身份信息**：`conversation_id` / `tenant_id` / `user_id` 在 `Session::tool_context()` 中自动填充。memory 工具（步骤 8）通过 `ctx.tenant_id` + `ctx.user_id` 确定读写 scope，无需额外参数。`conversation_id` 为 `None` 时表示纯内存模式，工具实现可据此判断是否跳过 DB 操作。
