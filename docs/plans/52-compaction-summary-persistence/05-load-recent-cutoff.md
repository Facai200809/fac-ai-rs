# 步骤 05：重建分界（`load_recent_messages` cutoff + `load_checkpoint` 接摘要）

> 文件：`src/agent/store.rs`
> 依赖：[02](./02-store-persist-and-read.md)

---

## 目标

重建历史从"最近 N 轮窗口"改为"有摘要时从最后摘要点之后完整轮次拉取"，杜绝全量重建 + 长序列同毫秒错序 400。

## 模块结构

```
src/agent/
└── store.rs   ← load_recent_messages 增 cutoff 分界参数;load_checkpoint 读取摘要并接分界
```

## 核心定义

签名变更：

```rust
/// cutoff：Some((sb, st)) = 有最后摘要，只拉摘要点之后的完整轮次；
///          None = 无摘要，走既有 max_window_turns 最近窗口(现行行为)
pub(crate) async fn load_recent_messages(
    db: &DatabaseConnection,
    conversation_id: i64,
    max_window_turns: usize,
    cutoff: Option<(i32, i32)>,
) -> anyhow::Result<Vec<Message>>
```

实现要点：

```rust
// 1. 查询（有 cutoff 时加 WHERE 分界；无则查全量再走 window）
let mut query = message::Entity::find()
    .filter(message::Column::ConversationId.eq(conversation_id))
    .filter(message::Column::DeletedAt.is_null());

let cutoff = match cutoff {
    Some((sb, st)) => {
        // 分界：batch > sb；或 (batch == sb 且 turn >= st)。turn 为 NULL 的旧/用户消息仅当所在 batch > sb 保留。
        query = query.filter(
            Condition::any()
                .add(message::Column::Batch.gt(sb))
                .add(Condition::all()
                    .add(message::Column::Batch.eq(sb))
                    .add(message::Column::Turn.is_not_null())
                    .add(message::Column::Turn.gte(st)))
        );
        Some((sb, st))
    }
    None => None,
};

let all_rows = query.order_by_desc(Batch).order_by_desc(Turn)
    .order_by_asc(CreatedAt).order_by_asc(Id).all(db).await?;

// 2. 收集坐标：
//    有 cutoff → 直接收所有在分界内的坐标(pair 不再受 max_window_turns 限，仍按完整 turn)
//    无 cutoff → 走既有最近 max_window_turns 个 distinct (batch,turn) 收集
// 3. 加载坐标消息 + batch/turn/created_at/id 四段排序(不变)
```

`load_checkpoint`（约 544 行）接入摘要：

```rust
// 读最后一条摘要 → 取分界坐标 → 加载分界后消息 → 摘要文本随 CheckpointRestore 返回
let summary_row = self.load_last_summary().await?;      // 步骤02
let cutoff = summary_row.as_ref().map(|r| (r.batch, r.turn));
let messages = load_recent_messages(&self.db, self.conversation_id, max_window_turns, cutoff).await?;
// ...
summary: summary_row.map(|r| r.summary),
```

## 调用关系

```
load_checkpoint ─→ load_last_summary ─→ cutoff=(sb,st)
              └→ load_recent_messages(.., cutoff) ──WHERE 分界──> chat_messages(摘要点后完整轮)
                                                    └─> CheckpointRestore{ messages, summary }
```

## 调用点同步（新增参数后必须同步）

`load_recent_messages` 新增 `cutoff` 参数后，除内部 `store.rs:556`（由 `load_checkpoint` 提供 cutoff）外，**唯一外部调用点是 `test/unit/agent_store.rs:463`**，必须同步补传 `None`，否则既有测试编译失败（Rust 无默认参数）。

## 设计要点

1. 分界按**完整 turn 坐标**而非 id/时间戳物理分界：摘要点是完整结束并落盘的一轮，整轮要么进摘要、要么整轮重放，配对数闭合，永不半途截断诱发 `tool` 孤儿 400（ADR-052 决策 3 的硬约束）。
2. 摘要点 turn **重放（含 `>= st`）**：轻量冗余换绝对安全；摘要点之前批次完全不拉、靠摘要承接。
3. `turn` 为 NULL 的处理：用户消息（ADR-048，batch 有值、turn None）若在摘要点之后的批次 `batch > sb` 必须保留；`(batch == sb, turn None)` 属摘要点前旧数据，不保留。
4. 分界后消息仍按 batch/turn/created_at/id 四段排序：同毫秒 (assistant, tool) 对的 id 决胜排序保留，双保险。
5. 无摘要（None）完全回退现状：老会话/从未压缩的会话零行为变化，无迁移风险。
6. **任务锚点依赖摘要承接**：分界会排除摘要点所在 batch、`turn=None` 的最新 user 输入（ADR-048 语义），恢复后 `session.last_user_message()`（session.rs:372）可能返回空、任务锚点暂时缺失——这是 ADR-052 决策 6「摘要点是压缩固有取舍」的预期行为，恢复逻辑**不得**据此视为 bug；用户意图已由注入 system 的摘要保留。