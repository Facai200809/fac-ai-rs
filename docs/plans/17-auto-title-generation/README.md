# 计划 17：首轮 batch 开始时自动生成对话标题

> 依据：[ADR-023](../../../decisions/023-auto-title-generation.md)（首个 batch 开始时由大模型生成标题并更新 DB，仅触发一次，不写消息/工具表、不发 SSE）

## 目标

在 agent 首个 batch（首次用户输入）开始时，由大模型根据用户输入生成一个简洁标题，更新 `conversation.title`；从第二个 batch 起不再触发。标题生成是旁路动作——不写 `messages` / `tool_executions`，不发 SSE 事件。

**验收命令**：`cargo build` + `cargo test` + `bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast` 全部通过。

## 架构总览

```
src/agent/
├── mod.rs                     ← 新增 `pub mod title;` 登记
├── title.rs                   ← 标题生成（新）：generate_title / clean_title
└── loop_engine.rs             ← run_core 集成：首轮 batch 触发 + 调 update_title（已存在）
```

复用既有能力（零新增 DB / 类型）：
- `ConversationContext::update_title(&self, title: &str)`（`agent/store.rs`，已存在）
- `LlmProvider::chat(&history, &[])`（非流式、无工具，`agent/provider/trait.rs`，已存在）

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 01 | [01-title-generator.md](./01-title-generator.md) | 新增 `title.rs`：提示词 + 调用 provider.chat + 标题清洗 | 无 |
| 02 | [02-loop-engine-integration.md](./02-loop-engine-integration.md) | `run_core` 首轮 batch 触发 + 持久化标题 | 01 |
| 03 | [03-tests.md](./03-tests.md) | 标题清洗 / 生成逻辑单元测试 | 01 |
| 04 | [04-contract-and-verification.md](./04-contract-and-verification.md) | 契约检查 + 编译 + selfcheck 验证 | 02、03 |

## 依赖关系图

```
01-title-generator ──► 02-loop-engine-integration ──► 04-contract-and-verification
        │
        └────────────► 03-tests ────────────────────► 04-contract-and-verification
```

- 02 依赖 01（调用 `title::generate_title`）
- 03 依赖 01（测试 `generate_title` / `clean_title`）
- 04 依赖 02、03（全部落地后统一验证）

## 约定

- 依赖方向：`agent → shared`，本计划全部改动在 `src/agent/` 内，无跨层新增。
- import 用绝对路径 `use crate::...`。
- 注释中文，公开项加 `///` 文档注释。
- 标题生成失败不阻断主循环（`warn!` 后继续），符合「审计写入不阻塞 loop」既有风格。
- 不引入任何新依赖、新配置字段、新表/新列。
