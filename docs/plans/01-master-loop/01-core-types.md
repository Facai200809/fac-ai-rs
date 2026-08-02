# 步骤 1：核心数据结构

> 文件：`src/agent/tool.rs` + `src/agent/message.rs`
> 依赖：无（一切的基础）

---

## 目标

定义 master loop 运转所需的全部核心类型。这些类型是 loop、registry、hook、session、provider 之间的通用语言，必须最先确定。

---

## 模块结构

```
src/agent/
├── tool.rs        ← Tool trait + ToolResult + ContentBlock + ToolCall
└── message.rs     ← Message / MessageRole / ConversationHistory
```

---

## 1.1 tool.rs：Tool trait 与结果类型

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
    /// - `ctx`：执行上下文（session_id、workspace 路径等，见步骤 4）
    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult;
}
```

### ToolContext（工具执行上下文）

```rust
/// 工具执行时的运行时上下文
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// 当前 session ID
    pub session_id: String,
    /// 沙箱 workspace 路径（脚本文件读写边界）
    pub workspace: PathBuf,
    /// 当前轮次号（用于预算追踪）
    pub turn: usize,
}
```

### ToolCall（解析后的工具调用）

```rust
/// 从 LLM 响应中解析出的工具调用
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: serde_json::Value,
}
```

---

## 1.2 message.rs：消息与对话历史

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
message.rs                 tool.rs
  Message                    Tool (trait)
  ├─ ContentBlock::Text      ToolResult
  ├─ ContentBlock::ToolUse   ToolCall
  └─ ContentBlock::ToolResult  ToolContext
       ↑                          ↑
       └──────────┬───────────────┘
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
5. **不引入 genai 类型**：message.rs 和 tool.rs 是纯领域模型，不依赖任何 provider 库。转换在 provider 层完成（步骤 5）。
