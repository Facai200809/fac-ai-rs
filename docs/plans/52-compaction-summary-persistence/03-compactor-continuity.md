# 步骤 03：compactor 二次压缩连续性

> 文件：`src/agent/context/compactor.rs`
> 依赖：无（纯逻辑，可与 02/04 并行）

---

## 目标

修复"二次压缩丢摘要"缺陷：把已存在的压缩摘要纳入下一次压缩的摘要输入，保证多轮压缩历史连续。

## 模块结构

```
src/agent/
└── context/compactor.rs   ← compact_history 增 prior_summary 参数并拼入序列化输入
```

## 核心定义

签名变更：

```rust
/// 执行上下文压缩——调 LLM 把历史浓缩为摘要 + 最新 user 消息
///
/// prior_summary：上次压缩生成的摘要（session.compaction_summary），
/// 需纳入本次压缩输入，防止多轮压缩历史连续性断裂（ADR-052 决策 4）。
pub async fn compact_history(
    history: &ConversationHistory,
    provider: &dyn LlmProvider,
    base_prompt: &str,
    prior_summary: Option<&str>,
) -> anyhow::Result<(ConversationHistory, String)>
```

实现要点（`compact_history` 体内）：

```rust
// 1. 序列化现有历史（保留现有 serialize_history_for_summary）
let serialized = serialize_history_for_summary(history);

// 2. 若存在上次摘要，作为独立前置段落拼入 LLM 摘要输入，再接（序列化后的）后续对话
//    （history[0] 是 system(base)，serialize 会跳过；上次摘要不同步在 system 里，须单独传入）
let summary_input = match prior_summary {
    Some(prev) => format!(
        "--- 此前已摘要的历史 ---\n{prev}\n--- 摘要之后的对话 ---\n{serialized}"
    ),
    None => serialized,
};

// 3. summary_prompt 内引用 summary_input 而非 serialized
```

`serialize_history_for_summary` 本身**不改**（仍跳过首条 system）；前置摘要的拼接放在 `compact_history` 组合层。

## 调用关系

```
maybe_compact(session) → compact_history(history, provider, base_prompt, session.compaction_summary.as_deref())
                              └─ 拼接 prior_summary → LLM 生成 → (new_history, 新摘要)
```

## 设计要点

1. `prior_summary` 独立入参而非写入 `history`：摘要不能进 `session.history` 的 system 消息（ContextBuilder 每轮覆盖 system 消息，见 `builder.rs` 注释），故须经参数显式传递进 LLM 摘要输入。
2. `serialize_history_for_summary` 保留跳过首条 system：该处是 base_prompt，不含工具清单/记忆等动态段；旧摘要在 `compaction_summary` 而不在 system，故需 `prior_summary` 单独补位。
3. 组合层拼接（不改序列化函数）：职责单一，序列化保持纯文本化，摘要承接逻辑集中在 `compact_history`。