# 步骤 5：Provider trait 抽象与 genai 封装改造

> 文件：`src/agent/provider/mod.rs`（改造）+ `src/agent/provider/trait.rs`（新增）
> 依赖：[步骤 1](./01-core-types.md)（Message、ToolCall、ToolSpec）

---

## 目标

将现有 `provider/mod.rs` 中的 genai 直接调用抽象为 `LlmProvider` trait，让 LoopEngine 面向 trait 编程，不绑定 genai。现有 demo 函数保留为 provider 层内部测试。

---

## 模块结构

```
src/agent/provider/
├── mod.rs          ← 对外出口：build_provider() + pub use
├── trait.rs        ← LlmProvider trait + ProviderResponse + StopReason
└── genai.rs        ← GenaiProvider 实现（从现有 mod.rs 迁移）
```

> 现有 `mod.rs` 中的 demo 函数（`run_chat_demo` / `run_tool_demo` / `run_structured_demo`）迁移到 `genai.rs` 内部，作为 provider 自测工具。

---

## 5.1 StopReason（停止原因）

```rust
/// LLM 推理的停止原因
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// 模型主动结束（输出最终文本回答）
    EndTurn,
    /// 模型请求调用工具
    ToolUse,
    /// 达到最大 token 数
    MaxTokens,
    /// 其他停止原因（provider 特定）
    Other(String),
}
```

---

## 5.2 ProviderResponse（Provider 返回的统一结果）

```rust
use crate::shared::schema::chat::{Message, ToolCall};

/// Provider 执行一次推理后的统一返回
#[derive(Debug, Clone)]
pub struct ProviderResponse {
    /// 停止原因
    pub stop_reason: StopReason,

    /// 模型输出的文本内容（end_turn 时有值）
    pub text: Option<String>,

    /// 模型请求的工具调用（tool_use 时有值）
    pub tool_calls: Vec<ToolCall>,

    /// 本次推理消耗的成本（美元）
    pub cost_usd: f64,
}

impl ProviderResponse {
    /// 转为 Assistant Message 追加到 history
    pub fn to_message(&self) -> Message {
        if self.stop_reason == StopReason::EndTurn {
            Message::assistant_text(self.text.as_deref().unwrap_or(""))
        } else {
            Message::assistant_tool_use(self.tool_calls.clone())
        }
    }
}
```

---

## 5.3 LlmProvider trait

```rust
use crate::shared::schema::chat::ConversationHistory;
use crate::agent::tool::ToolSpec;

/// LLM Provider 统一接口
///
/// LoopEngine 面向此 trait 编程，不绑定 genai 或任何特定 provider。
#[async_trait::async_trait]
pub trait LlmProvider: Send + Sync {
    /// 执行一次推理
    ///
    /// - `history`：完整对话历史（含 system prompt）
    /// - `tools`：可用工具规格（注入 LLM 的 tools 参数）
    ///
    /// 返回 `ProviderResponse`（文本 / 工具调用 / 成本）
    async fn chat(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
    ) -> anyhow::Result<ProviderResponse>;
}
```

---

## 5.4 GenaiProvider 实现

将现有 genai 调用封装为 `LlmProvider` 的实现：

```rust
use genai::Client;

/// 基于 genai 的 Provider 实现
pub struct GenaiProvider {
    client: Client,
    model: String,
}

impl GenaiProvider {
    /// 从 LlmConfig 构造（复用现有 build_client 逻辑）
    pub fn from_config(cfg: &LlmConfig) -> anyhow::Result<Self> {
        let client = build_client(cfg)?;
        Ok(Self { client, model: cfg.model.clone() })
    }
}

#[async_trait]
impl LlmProvider for GenaiProvider {
    async fn chat(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        // 1. 转换：ConversationHistory → genai::ChatRequest
        let chat_req = convert_history_to_genai(history, tools);

        // 2. 调用 genai
        let res = self.client.exec_chat(&self.model, chat_req, None).await?;

        // 3. 转换：genai::ChatResponse → ProviderResponse
        Ok(convert_genai_response(res))
    }
}
```

### 关键转换函数

```rust
/// 我们的 Message → genai ChatMessage
fn convert_history_to_genai(
    history: &ConversationHistory,
    tools: &[ToolSpec],
) -> genai::chat::ChatRequest { ... }

/// genai ChatResponse → 我们的 ProviderResponse
fn convert_genai_response(res: genai::chat::ChatResponse) -> ProviderResponse { ... }

/// 成本计算：从 genai 返回的 token 用量计算美元成本
fn calculate_cost(usage: &genai::chat::Usage, model: &str) -> f64 { ... }
```

---

## 5.5 mod.rs 对外出口

```rust
// src/agent/provider/mod.rs

// trait 定义文件名为 trait.rs；因 `trait` 是保留字，mod 声明用 path 属性转义
#[path = "trait.rs"] pub mod provider_trait;
pub mod genai;

pub use provider_trait::{LlmProvider, ProviderResponse, StopReason};

/// 从 AppConfig 构造 Provider（工厂函数）
pub fn build_provider(cfg: &LlmConfig) -> anyhow::Result<Box<dyn LlmProvider>> {
    Ok(Box::new(GenaiProvider::from_config(cfg)?))
}
```

---

## 5.6 调用关系

```
agent run 命令入口：
  let provider = provider::build_provider(&cfg.agent.llm)?;
  // provider: Box<dyn LlmProvider>

LoopEngine 内：
  ┌──────────────────────────────────────────────┐
  │  LoopEngine 持有 &dyn LlmProvider             │
  │                                                │
  │  每轮 REASON：                                 │
  │  provider.chat(                                │
  │      &session.history,                         │
  │      &registry.tool_specs()                    │
  │  ) → ProviderResponse                          │
  │     ├── stop_reason: EndTurn → 提取 text       │
  │     └── stop_reason: ToolUse → 提取 tool_calls │
  └──────────────────────────────────────────────┘
```

---

## 5.7 设计要点

1. **trait 文件命名**：文件名用 `trait.rs`（语义清晰），但 `trait` 是 Rust 保留字不能直接 `mod trait;`。统一用 `#[path = "trait.rs"] pub mod provider_trait;` 声明，再 `pub use` 重导出，外部仍用 `crate::agent::provider::LlmProvider` 访问。该约定适用于 `tool/trait.rs`、`hook/trait.rs` 等所有 trait 定义文件。

2. **转换逻辑隔离**：`convert_history_to_genai` 和 `convert_genai_response` 是 genai 特定的适配代码，全部封装在 `genai.rs` 内。未来增加 OpenAI 原生 provider 或 Anthropic 原生 provider 时，各自有独立的转换函数。

3. **成本计算**：需要维护一个简单的模型价格表（`model → (input_cost_per_1k, output_cost_per_1k)`）。当前可硬编码常用模型，未来迁移到配置。

4. **现有 demo 函数保留**：`run_chat_demo` 等函数不删除，迁移到 `genai.rs` 作为模块内测试工具，验证 genai 连通性。

5. **trait 只有一个方法**：`chat()` 是最小接口。流式输出（streaming）当前不纳入 trait——master loop 的调度逻辑需要完整响应后才决策，流式只是 UX 优化，可以在 Provider 层内部处理流式并在返回时给完整结果。

---

## 5.8 伪代码：转换流程

```rust
// ConversationHistory → genai ChatRequest
fn convert_history_to_genai(history: &ConversationHistory, tools: &[ToolSpec]) -> ChatRequest {
    let mut req = ChatRequest::from_system("");  // 占位

    for msg in &history.messages {
        match msg.role {
            MessageRole::System => req = ChatRequest::from_system(extract_text(msg)),
            MessageRole::User => req = req.append_message(ChatMessage::user(extract_text(msg))),
            MessageRole::Assistant => {
                // 处理纯文本和工具调用两种情况
                for block in &msg.content {
                    match block {
                        ContentBlock::Text { text } => req.append_message(ChatMessage::assistant(text)),
                        ContentBlock::ToolUse { id, name, input } => {
                            // 转为 genai ToolCall
                        }
                    }
                }
            }
            MessageRole::Tool => {
                // ToolResult → genai ToolResponse
            }
        }
    }

    // 注入工具定义
    for spec in tools {
        req = req.append_tool(Tool::new(&spec.name)
            .with_description(&spec.description)
            .with_schema(spec.schema.clone()));
    }

    req
}
```
