# 步骤 2：Store 层事务化 checkpoint

> 文件：`src/shared/db/operator.rs` + `src/agent/store.rs`
> 依赖：[步骤 1](./01-run-snapshot-model.md)
> 对应契约：`agent-contract.md` §7（唯一写入口）、`database-contract.md` §7（`operator::begin`）

---

## 目标

- `operator` 增加事务辅助 `begin()`。
- `ConversationContext` 增加 `checkpoint()`（单事务写：消息 + 工具审计 + run 快照 + 会话状态）与 `load_checkpoint()`（对称读，崩溃恢复）。
- 旧的 `save_msg` / `save_tool_execution` / `update_status` 保留但**标记为"网关/测试用"，运行时主路径不再调用**（步骤 8 收口）。

## 模块结构

```
src/
├── shared/db/operator.rs   ← [改] +begin(db) -> DatabaseTransaction
└── agent/store.rs          ← [改] +CheckpointDelta / +CheckpointRestore / +checkpoint() / +load_checkpoint()
```

## 核心定义

```rust
// ── shared/db/operator.rs ──
use sea_orm::{DatabaseConnection, DatabaseTransaction};

/// 开启一个数据库事务（checkpoint 单事务提交用）
pub async fn begin(db: &DatabaseConnection) -> anyhow::Result<DatabaseTransaction> {
    Ok(db.begin().await?)
}

// ── agent/store.rs ──

/// 一轮 checkpoint 的写入载荷（LoopEngine 在 StepEnd 组装）
pub struct CheckpointDelta {
    pub messages: Vec<(Message, Option<i32>)>,      // (消息, turn)
    pub tool_executions: Vec<ToolExecRecord>,       // 复用现有 save_tool_execution 参数结构
    pub status: &'static str,                        // running / waiting / completed / budget_exhausted
    pub turn: i32,
    pub cost_usd: f64,
    pub state: Option<serde_json::Value>,            // 步骤 4 写入 suspended_calls
}

/// checkpoint 的对称读结果
pub struct CheckpointRestore {
    pub status: String,
    pub turn: i32,
    pub cost_usd: f64,
    pub state: Option<serde_json::Value>,
    pub messages: Vec<Message>,                     // 最近窗口消息（复用 load_from_db 的 distinct-turn 查询）
}

impl ConversationContext {
    /// 唯一写入口——单事务提交一轮 checkpoint
    pub async fn checkpoint(&self, delta: &CheckpointDelta) -> anyhow::Result<()> {
        let tx = operator::begin(&self.db).await?;
        // 1. insert chat_messages（delta.messages）
        // 2. insert agent_tool_executions（delta.tool_executions）
        // 3. upsert agent_run_snapshots（conversation_id 最新行：status/turn/cost_usd/state）
        // 4. update chat_conversations（status / total_turns / total_cost_usd）
        // 任一失败 → tx.rollback() + 返回 Err（整体回滚，MUST NOT 部分落盘）
        tx.commit().await?;
        Ok(())
    }

    /// 对称读——恢复最新 checkpoint（快照 + 最近 max_window 个 turn 的消息）
    pub async fn load_checkpoint(
        &self,
        max_window_turns: usize,
    ) -> anyhow::Result<CheckpointRestore>;
}
```

## 调用关系

```
LoopEngine（StepEnd） ──▶ store.checkpoint(delta) ──▶ operator::begin + 四写操作 + commit
LoopEngine（run 开头）─▶ store.load_checkpoint(n) ──▶ 最新快照 + 消息窗口
```

## 设计要点

1. **事务边界 = 一个 turn**：消息 + 审计 + 快照 + 会话状态同事务，任一失败整体回滚——数据完整性优先（`agent-contract.md` §7 错误传播分层）。
2. **复用现有查询逻辑**：`load_checkpoint` 的消息窗口部分复用 `Session::load_from_db` 的 distinct-turn 两阶段查询，抽成 `store` 内公共函数，避免重复实现（`coding-rule.md` §8 复用原则）。
3. **乐观锁暂缓**：单进程写无并发冲突，`expected_message_count` 守卫推迟到步骤 8 按需补（写入口收口后加只改一处）。
4. **身份缓存**：`checkpoint` 内部复用 `self.tenant_id` / `self.user_id` 缓存（现有 `ConversationContext::new` 已一次性解析）。
