# 步骤 3：产物索引按 path 去重（store）

> 文件：`src/agent/store.rs`
> 依赖：[步骤 2](./02-overwrite-dedup-register.md)

---

## 目标

`conversation::checkpoint()` 对 `delta.artifacts` 的合并由"顺序追加不去重"改为"按 `path` 覆盖去重"——同一 `path` 全程只保留最新 `{path, suffix, size}`，使 `conversations.artifacts` 对该会话始终唯一。

## 模块结构

```
src/agent/
└── store.rs   ← checkpoint() artifacts 合并逻辑改造
```

## 核心定义

```rust
// checkpoint() 内 artifacts 段改造（伪代码，替换原 merged.extend）
// 结构上维持"同事务 SELECT 当前 → 内存合并 → Set"；仅把合并语义改为按 path 覆盖
if !delta.artifacts.is_empty() {
    let mut merged: Vec<ConversationArtifact> =
        /* SELECT conversations.artifacts → 反序列化 */;

    // 按 path 覆盖：遍历 delta，已存在则该 path 更新 size，未存在则追加
    // （同一轮 delta 内同 path 多次出现时，后者覆盖前者，最终为最新）
    for a in &delta.artifacts {
        match merged.iter_mut().find(|x| x.path == a.path) {
            Some(existing) => *existing = a.clone(),
            None => merged.push(a.clone()),
        }
    }

    /* Set conversations.artifacts = merged（其余不变） */
}
```

## 调用关系

```
store.checkpoint(delta)
   └─► artifacts 非空 → SELECT current → 按 path 覆盖合并 → Set 整列（同事务）
   （delta.artifacts 由步骤 2 的 register_written_artifact 收集，同 path 只会是"最新 size"）
```

## 设计要点

1. **合并语义"按 path 覆盖"而非"全量去重后排序"**：保留该 path 首次登记的相对位置（首次顺序稳定），覆盖只更新其 `size`；产物列表顺序反映"首次产出顺序"，符合预期且无位置漂移。
2. **维护 `checkpoint` 单写入口红线**：仍在既有事务内 SELECT→合并→Set，不新增写路径；串行运行前提不变（coding-rule §10.1）。
3. **对既有重复数据的兼容**：若历史已累积同 path 多条（如本 bug 产生的脏数据），合并时后出现的 delta 覆盖第一条，后续无 delta 的同 path 重复会保留旧条目——不主动清理历史脏数据，仅保证**新写入**不再累积；如需清理属一次性数据修复，不在本计划范围（记录待前端/运维数据修复）。
4. **性能**：`find` 线性查找，产物条数通常在个位~十位量级，无索引需求（ADR-028 既定 `artifacts` 无索引）。