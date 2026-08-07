# 步骤 5：Store / Checkpoint 适配（(batch, turn) 坐标写读）

> 文件：`src/agent/store.rs`
> 依赖：[步骤 2](./02-message-batch-coordinate.md)、[步骤 3](./03-db-migration.md)、[步骤 4](./04-loop-engine-integration.md)

---

## 目标

`ConversationContext` 全部写读路径适配 (batch, turn) 坐标：`checkpoint()` 落盘消息/审计/快照的 batch 与 total_turns；`load_checkpoint()` 恢复新字段；`load_recent_messages()` 按复合坐标做滑动窗口；网关路径 `save_msg` / `save_tool_execution` / `update_status` 同步签名。

---

## 模块结构

```
src/agent/store.rs   ← [改] checkpoint / load_checkpoint / load_recent_messages / save_msg / save_tool_execution / update_status / model_to_message
```

---

## 核心定义

```rust
// ── checkpoint()（事务性唯一写入口，单事务内四步）──

pub async fn checkpoint(&self, delta: &CheckpointDelta) -> anyhow::Result<()> {
    let tx = operator::begin(&self.db).await?;

    // 1. 消息落盘：batch 列 = msg.batch 或 delta 元组的 batch（None → NULL）
    for (msg, batch, turn) in &delta.messages {
        let active = message::ActiveModel {
            /* 既有字段不变 */
            batch: Set(*batch),          // [新] Option<i32> 直接透传
            turn: Set(*turn),
            ..Default::default()
        };
        message::ActiveModel::insert(active, &tx).await?;
    }

    // 2. 工具审计落盘：batch 列 = exec.batch
    for exec in &delta.tool_executions {
        let active = tool_execution::ActiveModel {
            /* 既有字段不变 */
            batch: Set(exec.batch),      // [新]
            turn: Set(exec.turn),
            ..Default::default()
        };
        tool_execution::ActiveModel::insert(active, &tx).await?;
    }

    // 3. run 快照 upsert：batch / turn（batch 内相对）/ total_turns / cost_usd
    let mut active: run_snapshot::ActiveModel = /* 查后转或新建 */;
    active.status = Set(delta.status.to_string());
    active.batch = Set(delta.batch);          // [新]
    active.turn = Set(delta.turn);
    active.total_turns = Set(delta.total_turns);  // [新]
    active.cost_usd = Set(delta.cost_usd);
    active.state = Set(delta.state.clone());

    // 4. 会话状态同步：conversation.total_turns = delta.total_turns（累计语义不变）
    /* update_many：status / total_turns / total_cost_usd / updated_at */

    tx.commit().await?;
    Ok(())
}
```

```rust
// ── load_checkpoint()（对称读）──

pub async fn load_checkpoint(&self, max_window_turns: usize) -> anyhow::Result<CheckpointRestore> {
    /* 查最新快照 */
    Ok(CheckpointRestore {
        status: ...,
        batch: snap.as_ref().map(|s| s.batch).unwrap_or(0),              // [新] 0 = 旧快照 → 归一为 batch 1
        turn: snap.as_ref().map(|s| s.turn).unwrap_or(0),
        total_turns: snap.as_ref().map(|s| s.total_turns).unwrap_or(0),  // [新]
        cost_usd: ...,
        state: ...,
        messages: load_recent_messages(...).await?,
    })
}
```

```rust
// ── load_recent_messages()（复合坐标窗口）──

/// 加载某 conversation 最近 `max_window_turns` 个 distinct (batch, turn) 的消息（时间正序）
pub(crate) async fn load_recent_messages(
    db: &DatabaseConnection,
    conversation_id: i64,
    max_window_turns: usize,
) -> anyhow::Result<Vec<Message>> {
    // 1. 全量未删消息：order_by_desc(Batch).order_by_desc(Turn).order_by_asc(CreatedAt)
    //    （turn 已非全局有序，必须 batch 优先排序）
    // 2. 从最新向前扫描，收集最近 max_window_turns 个 distinct (batch, turn)
    //    HashSet<(Option<i32>, i32)>；batch 为 NULL 的消息（旧数据）按 (None, turn) 计
    // 3. 筛选属于这些坐标的消息，按 batch ASC + turn ASC + created_at ASC 排序
    // 4. 跳过首条 system（调用方注入新 system_prompt）
}
```

```rust
// ── 网关路径签名（⚠️ 仅网关工具 / 测试用，运行时主路径走 checkpoint）──

pub async fn save_msg(&self, msg: &Message, batch: Option<i32>, turn: Option<i32>) -> anyhow::Result<()> {
    // batch 列 = batch 参数（默认可取 msg.batch，由调用方传参保持显式）
}

pub async fn save_tool_execution(&self, batch: i32, turn: i32, /* 其余参数不变 */) -> anyhow::Result<()> {
    // 新增 batch 首参
}

pub async fn update_status(&self, status: &str, total_turns: i32, cost: f64) -> anyhow::Result<()> {
    // 语义保持累计：参数 turns 改名为 total_turns（调用方传 Budget.total_turns）
}
```

```rust
// ── model_to_message() ──
pub(crate) fn model_to_message(m: &message::Model) -> anyhow::Result<Message> {
    /* 既有逻辑不变 */
    Message { role, content, batch: m.batch, turn: m.turn }   // [新] 读 batch 列
}
```

---

## 调用关系

```
LoopEngine.persist_step ──▶ checkpoint(delta) ──▶ chat_messages(+batch) / agent_tool_executions(+batch)
                                                    / agent_run_snapshots(+batch,+total_turns) / chat_conversations(total_turns)
run()/resume() ──▶ load_checkpoint ──▶ CheckpointRestore{batch, turn, total_turns, ...} ──▶ restore_from_snapshot
ContextBuilder / 恢复 ──▶ load_recent_messages ──▶ distinct (batch, turn) 窗口
```

---

## 设计要点

1. **排序必须 batch 优先**：`turn` 归零后跨 batch 重复，`load_recent_messages` 现有 `order_by_desc(Turn)` 会把 batch2.turn0 排到 batch1.turn5 之前，窗口扫描错乱。复合排序 `(Batch DESC, Turn DESC)` 恢复「最新轮次优先」语义；消息时间序在坐标内由 `created_at` 维持。
2. **旧数据归一化**：快照 `batch = 0`（旧快照）在恢复时归一为 batch 1（`budget.batch = max(restore.batch, 1)`，由步骤 1 的 `restore_from_snapshot` 处理）；消息 `batch = NULL` 按 `(None, turn)` 参与窗口 distinct，等价于旧行为——旧会话首次新输入触发 start_batch 后即切换为新语义，无需数据回填。
3. **`total_turns` 随快照持久化而非推导**：恢复现场要求 `Budget.total_turns` 精确还原（checkpoint 投影依赖它），消息历史窗口被裁剪后无法推导累计值，故快照显式存列（步骤 3 设计要点 3）。
4. **`save_msg` 加 batch 参数保持显式**：网关工具调用方（gateway handler）与测试需同步传参；不采用「隐式取 msg.batch」是为了与 `turn` 参数的既有显式风格一致（调用方明确坐标）。
5. **checkpoint 消息 batch 来源二选一**：delta 三元组已含 batch，直接透传；`Message.batch` 作为内存冗余坐标（窗口裁剪 / 上下文组装用），两者在 LoopEngine 组装处保证一致（步骤 4 统一用 `with_coord` 设置）。
