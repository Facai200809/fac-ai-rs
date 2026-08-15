# 计划 19：Finish 终止路径消息落库与最终回复物化

> **决策依据**：[ADR-027](../../../decisions/027-finish-summary-materialization.md)
>
> **目标**：修复 `finish` 终止路径的「双缺口」——finish 轮 assistant/tool_result 消息凭空丢失（雪花 ID 缺口），且最终 summary 无 TEXT_MESSAGE 事件、无承载消息。建成后 `LoopOutcome::Completed { text }` 的最终文本**恒有一条 assistant text 消息承载**，流式事件与 DB 历史同源一致。验证命令：`cargo test`（新增/更新 finish 路径单测全绿）+ `bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast`。

---

## 架构总览

本计划改动集中、单一写入口不变，全部落在 agent 运行时主路径的终止收口处：

```
src/
├── agent/
│   └── loop_engine.rs                 ← 核心：终止工具检查块重写
│                                        （StepEnd checkpoint + summary 物化 + TEXT_MESSAGE 事件）
└── test/
    └── unit/
        └── loop_engine.rs             ← 单测：finish 路径消息数/事件/空 summary 断言

spec/
└── agent-contract.md                  ← 契约同步：§1 LoopOutcome 映射、§3 终止工具行为、finish 描述
```

**未涉及**（显式排除）：
- `src/agent/store.rs`：`checkpoint()` 唯一写入口零改动（复用既有 `persist_step`）
- `src/agent/provider/*`：Provider 流式推理零改动（物化走 loop_engine 自行发事件）
- `src/shared/schema/*`：无新增 wire 事件类型、无新增消息类型（复用既有 `Message::assistant_text` 与 `TextStart/Delta/End`）
- `src/worker/*`：`handle_outcome` 仍只打日志，事件已由 RedisStreamSink 发布
- 数据库：无新表 / 新迁移（复用 `chat_messages`）
- 存量历史数据：不迁移不回补（ADR-027 决策 5）

---

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 1 | [01-finish-path-checkpoint-materialize.md](./01-finish-path-checkpoint-materialize.md) | 终止工具块补 StepEnd checkpoint；summary 物化为独立 assistant text 消息（OutputTruncator 截断）；空 summary 跳过物化 | 无 |
| 2 | [02-text-message-events.md](./02-text-message-events.md) | 物化消息同步发布 TEXT_MESSAGE_START→CONTENT→END 三段式事件（独立 UUID messageId） | 1 |
| 3 | [03-unit-tests.md](./03-unit-tests.md) | 更新 finish 单测（消息数 4→5）+ 新增事件断言 + 空 summary 用例 | 1, 2 |
| 4 | [04-contract-sync.md](./04-contract-sync.md) | agent-contract.md §1/§3 + finish 工具描述同步（经 /facai-contract） | 1, 2 |
| 5 | [05-build-verify.md](./05-build-verify.md) | cargo build/test + selfcheck 依赖红线自检 + 提交 | 3, 4 |

---

## 依赖关系图

```
步骤 1（落库补全 + 物化收口）
   ├──→ 步骤 2（TEXT_MESSAGE 事件发布）
   │       ├──→ 步骤 3（单元测试）   ──┐
   │       └──→ 步骤 4（契约同步）   ──┤
   │                                   ↓
   └───────────────────────→ 步骤 5（编译验证 + 自检 + 提交）
```

- 步骤 1、2 串行（同改 `run_inner` 终止工具块，步骤 2 在步骤 1 的产物上追加事件发布）
- 步骤 3、4 可并行（分别改测试与契约，互不依赖）
- 步骤 5 汇合 3、4 后统一验证

---

## 约定

- **依赖方向**：改动仅涉及 `agent`（`loop_engine.rs`）与 `spec/` 文档，`use crate::` 方向不变（`agent → shared`），无越界
- **唯一写入口**：落库仍经 `ConversationContext::checkpoint()`（`persist_step` 薄封装），**禁止**在终止块直调 `save_msg`（`coding-rule.md` §10.1）
- **import 风格**：跨模块绝对路径；loop_engine.rs 新增 `use uuid::Uuid;`（uuid 已在 Cargo.toml，session.rs 同款用法）
- **命名**：辅助方法 `emit_text_message` / `materialize_finish_summary`（snake_case）；wire 事件名沿用官方 `TEXT_MESSAGE_*`（ADR-012，零自创）
- **注释语言**：中文，公开函数带 `///` 文档注释
- **事件与消息同源**：物化消息文本与 TEXT_MESSAGE 事件载荷为同一份（截断后）文本，杜绝「事件有、库里没有」
