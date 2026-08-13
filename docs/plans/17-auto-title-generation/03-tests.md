# 步骤 3：单元测试

> 文件：`src/test/unit/title.rs` + `src/test/unit/mod.rs`
> 依赖：[步骤 1](./01-title-generator.md)

---

## 目标

为标题生成模块补充单元测试，覆盖 `clean_title` 边界与 `generate_title` 的成功/空值路径。测试归口到 `src/test/unit/`（`test-rule.md` §1），不散落业务源码。

---

## 模块结构

```
src/test/unit/
├── mod.rs     ← 新增 `pub mod title;` + 顶部注释一行
└── title.rs   ← 本步骤新增
```

---

## 测试用例

用与 [loop_engine.rs](../../../src/test/unit/loop_engine.rs) 相同的 `MockProvider` 模式（预设响应序列，`chat` 依序返回）。

```rust
//! 标题生成模块单元测试（ADR-023）

use crate::agent::provider::{LlmProvider, ProviderResponse, StopReason};
use crate::agent::title::{clean_title, generate_title};
use crate::shared::schema::chat::{ConversationHistory, Message};

/// 预设返回单个响应 + 记录调用次数的 Mock Provider
struct MockTitleProvider { ... }

#[async_trait::async_trait]
impl LlmProvider for MockTitleProvider {
    async fn chat(
        &self,
        _history: &ConversationHistory,
        _tools: &[crate::agent::tool::ToolSpec],
    ) -> anyhow::Result<ProviderResponse> { ... }
}
```

用例清单：

| 用例 | 输入 | 断言 |
|------|------|------|
| `clean_title_去首尾空白` | `"  帮我写周报  "` | 返回 `"帮我写周报"` |
| `clean_title_去首尾引号` | `"\"帮我写周报\""` | 返回 `"帮我写周报"` |
| `clean_title_空串返回空` | `""` / `"  "` | 返回 `""` |
| `clean_title_超长截断` | 超过 `TITLE_MAX_CHARS` 的长串 | 返回长度 == `TITLE_MAX_CHARS` |
| `generate_title_正常返回` | provider 返回 `text = "\"周报撰写\""` | 返回 `"周报撰写"` |
| `generate_title_空文本报错` | provider 返回 `text = None`（或空） | 返回 `Err` |

---

## 设计要点

1. **纯函数优先覆盖**：`clean_title` 无 IO，测试集中覆盖边界（空白/引号/空/截断），成本低且稳定。
2. **Mock 复用既有模式**：`generate_title` 只依赖 `LlmProvider::chat`，用 `MockTitleProvider` 注入预设响应即可，无需真实 LLM 或 DB。
3. **触发条件不单独单测**：`generate_and_persist_title` 依赖 `ConversationContext`（需 DB），其 `batch == 1` 触发逻辑已在 [loop_engine.rs 既有测试](../../../src/test/unit/loop_engine.rs) 的状态机用例中间接覆盖，本计划不新增 DB 集成测试，避免过度设计。
