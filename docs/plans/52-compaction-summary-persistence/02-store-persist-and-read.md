# 步骤 02：store 摘要落库与读取

> 文件：`src/agent/store.rs`
> 依赖：[01](./01-migration-and-entity.md)

---

## 目标

在 `ConversationContext` 打通摘要的**写**（随当轮 checkpoint 同事务落库）与**读**（取最后一条摘要供重建），并让 `CheckpointRestore` 携带摘要文本。

## 模块结构

```
src/agent/
├── store.rs   ← CheckpointDelta 增 summary;checkpoint() 事务内写摘要;新增 load_last_summary;CheckpointRestore 增 summary
```

## 核心定义

新增载荷类型与字段变更：

```rust
/// 本轮刚生成的压缩摘要草稿（仅触发压缩的当轮 Some；坐标复用 delta.batch/turn）
#[derive(Debug, Clone)]
pub struct CompactionSummaryDraft {
    pub summary: String,
}

// CheckpointDelta 新增字段（追加到现有字段后）
pub struct CheckpointDelta {
    // ...现有字段...
    /// 本轮刚生成的压缩摘要（None = 本轮未压缩）
    pub summary: Option<CompactionSummaryDraft>,
}

// CheckpointRestore 新增字段
pub struct CheckpointRestore {
    // ...现有字段...
    /// 该会话最后一条压缩摘要文本（None = 从未压缩）
    pub summary: Option<String>,
}
```

`checkpoint()` 单事务内追加第 6 步（在现有 1–5 步之后、`tx.commit()` 之前）：

```rust
// 6. 压缩摘要落库（同事务）：当轮刚生成摘要时按 (conversation_id, batch, turn) upsert
if let Some(draft) = &delta.summary {
    let existing = compaction_summary::Entity::find()
        .filter(compaction_summary::Column::ConversationId.eq(self.conversation_id))
        .filter(compaction_summary::Column::Batch.eq(delta.batch))
        .filter(compaction_summary::Column::Turn.eq(delta.turn))
        .filter(compaction_summary::Column::DeletedAt.is_null())
        .one(&tx).await?;
    if let Some(model) = existing {
        let mut active: compaction_summary::ActiveModel = model.into();
        active.summary = Set(draft.summary.clone());
        compaction_summary::ActiveModel::update(active, &tx).await?;
    } else {
        let active = compaction_summary::ActiveModel {
            tenant_id: Set(self.tenant_id),
            conversation_id: Set(self.conversation_id),
            batch: Set(delta.batch),
            turn: Set(delta.turn),
            summary: Set(draft.summary.clone()),
            ..Default::default()
        };
        compaction_summary::ActiveModel::insert(active, &tx).await?;
    }
}
```

新增读取方法（挂在 `ConversationContext` impl 内，供 `load_checkpoint` 用）：

```rust
/// 读该会话最后一条压缩摘要（含坐标；None = 从未压缩）
pub(crate) async fn load_last_summary(&self) -> anyhow::Result<Option<CompactionSummaryRecord>>

#[derive(Debug, Clone)]
pub(crate) struct CompactionSummaryRecord {
    pub batch: i32,
    pub turn: i32,
    pub summary: String,
}
```

查询：`compaction_summary` 按 `conversation_id` 过滤 + `deleted_at IS NULL`，`order_by_desc(batch).order_by_desc(turn).order_by_desc(id).one()`。

## 调用关系

```
loop_engine.persist_step → store.checkpoint(&delta) ──同事务──> compaction_summary 表
restore 路径: store.load_checkpoint → store.load_last_summary → CheckpointRestore.summary
```

## 设计要点

1. 摘要写必须并入 `checkpoint()` 唯一写入口：保证"摘要点坐标"与该坐标消息落盘强一致（ADR-052 决策 3），任一失败整体回滚。
2. 坐标复用 `delta.batch/turn`（触发当轮）：无需为摘要引入独立坐标参数，多次压缩在不同轮自然坐标递增。
3. 幂等 upsert：同 `(conversation_id,batch,turn)` 冲突时更新而非插入，防重放/异常重复。
4. `load_last_summary` 按 batch/turn/id 三重降序取最后一条：保证多次压缩后取最新压缩点。