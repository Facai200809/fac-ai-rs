# 步骤 06：session 恢复摘要

> 文件：`src/agent/session.rs`
> 依赖：[02](./02-store-persist-and-read.md)、[05](./05-load-recent-cutoff.md)

---

## 目标

恢复时把"最后一条摘要"写回 `Session.compaction_summary`（取代当前"恢复即清空"），让摘要跨进程延续、并在恢复后再超阈值时可作为 `prior_summary` 承接。

## 模块结构

```
src/agent/
└── session.rs   ← restore_from_snapshot 恢复 compaction_summary;更新注释
```

## 核心定义

`restore_from_snapshot`（当前约 358–368 行）改造：

```rust
// (既有) 组装 history：system(若有) + restore.messages(已分界，见步骤05)
// ...
// 恢复压缩摘要：CheckpointRestore.summary = 该会话最后一条摘要(步骤02/05 已填充)
self.compaction_summary = restore.summary.clone();
```

原第 367–368 行注释（"DB 恢复的是完整历史，清除压缩摘要"）需同步更正：恢复的是**分界后**历史 + 摘要，不再清空。

## 调用关系

```
store.checkpoint(落摘要) → store.load_checkpoint(读摘要) → CheckpointRestore.summary
    → session.restore_from_snapshot → compaction_summary = Some(summary)
    → builder.apply 每轮注入 system(摘要段)【既有逻辑，无需改】
    → 再次超阈值即 maybe_compact → compact_history(prior_summary=该摘要) → 承接
```

## 设计要点

1. 摘要恢复而不是清空：重建语义由"DB 原始全量"变为"最后摘要 + 摘要点后真实消息"，摘要必须回到 `compaction_summary` 才能被 `builder.apply` 注入 system。
2. 恢复后二次压缩自动承接：`compaction_summary` 有值，下一次 `maybe_compact` 会把它作为 `prior_summary` 传入（步骤 03/04），摘要连续性与 DB 一致，不再因重建而断裂。
3. `builder.rs` 不动：`build_system_prompt` 已支持注入 `compaction_summary` 段落（`builder.rs:75`），统一承接摘要展示。
4. 兼容性：从未压缩的会话 `restore.summary = None`（步骤 05 未填充），`compaction_summary` 保持 `None`，行为与现状一致。
5. **恢复后任务锚点可能为空**：分界后历史可能不含最新 user 输入（见 05 设计要点 6），`last_user_message()`（session.rs:372）可能返回空。此非 bug，属 ADR-052 决策 6 取舍：用户意图由摘要承接（`builder.apply` 已把摘要注入 system）。`restore_from_snapshot` 不得为"弥补锚点"而强制把摘要文本追加进 `history`（否则会与 builder 的摘要段重复）。