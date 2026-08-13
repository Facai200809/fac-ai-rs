# 步骤 1：标题生成模块

> 文件：`src/agent/title.rs`
> 依赖：无

---

## 目标

新增标题生成模块，封装「根据用户输入生成对话标题」的逻辑：构造独立标题提示词，非流式调用 `LlmProvider::chat`，并对模型输出做清洗（去引号、截断、空值防护）。

---

## 模块结构

```
src/agent/
├── mod.rs        ← 新增 `pub mod title;`
└── title.rs      ← 标题生成（本步骤新增）
```

---

## 核心定义

```rust
//! 对话标题自动生成（ADR-023）
//!
//! 首个 batch 开始时由大模型根据用户输入生成标题，更新 conversation.title。
//! 旁路动作：不写 messages / tool_executions，不发 SSE。

use crate::agent::provider::LlmProvider;
use crate::shared::schema::chat::{ConversationHistory, Message};

/// 标题生成 system prompt（独立于主 agent 的 MASTER_SYSTEM_PROMPT）
const TITLE_SYSTEM_PROMPT: &str = "\
你是一个标题生成助手。请根据用户输入生成一个简洁、准确的对话标题，\
不超过 20 个字。只输出标题本身，不要任何前缀、解释、标点或换行。";

/// 标题最大长度（安全截断兜底，超出则截断）
const TITLE_MAX_CHARS: usize = 50;

/// 生成对话标题（非流式、无工具，旁路调用）
///
/// 构建只含 system + user 的独立历史，调用 [`LlmProvider::chat`]，
/// 对返回文本做清洗；清洗后为空则返回 Err（调用方跳过标题更新）。
pub(crate) async fn generate_title(
    provider: &dyn LlmProvider,
    user_input: &str,
) -> anyhow::Result<String> { ... }

/// 清洗模型输出：去首尾空白、去首尾引号、截断、空值兜底
///
/// 纯函数，便于单测。空输入返回空字符串。
pub(crate) fn clean_title(raw: &str) -> String { ... }
```

`generate_title` 伪代码流程：

```rust
let mut history = ConversationHistory::new(TITLE_SYSTEM_PROMPT);
history.append(Message::user(user_input));
let resp = provider.chat(&history, &[]).await?;
let title = clean_title(resp.text.as_deref().unwrap_or(""));
if title.is_empty() {
    anyhow::bail!("标题生成为空");
}
Ok(title)
```

---

## 调用关系

```
LoopEngine::run_core
        │  首轮 batch（batch == 1）
        ▼
title::generate_title(provider, effective_input)
        │  非流式，无工具，无 sink
        ▼
LlmProvider::chat(&history, &[])   ──►   ProviderResponse.text
        │
        ▼
clean_title(text)  ──►  String（供 update_title 使用）
```

数据流只返回一个 `String`，不产生任何流式事件、不落消息/工具表。

---

## 设计要点

1. **独立提示词**：标题生成是轻量、单一目的的调用，不能复用主 agent 的 `MASTER_SYSTEM_PROMPT`（那是任务执行提示词，会引导模型执行任务而非只出标题）。故在 `title.rs` 内置专用 `TITLE_SYSTEM_PROMPT`。
2. **非流式 + 无工具**：标题只需一句短文本，用 `LlmProvider::chat`（非流式）即可，不传 `tools`（空切片），也不接 `sink`——从机制上保证「不发 SSE」。
3. **纯函数清洗**：`clean_title` 不依赖 IO，把「去空白/去引号/截断/空值」独立出来，便于单测覆盖边界；`generate_title` 只负责 IO 与编排。
4. **空值防护**：模型偶尔返回空文本或只回引号，`generate_title` 在清洗后为空时 `bail!`，由调用方 `warn!` 并跳过更新，避免把空串写进 `conversation.title`。
5. **复用优先**：直接复用 `ConversationHistory` / `Message`（`shared/schema/chat`）与 `LlmProvider::chat`，不新建消息类型、不新建 provider 接口。
