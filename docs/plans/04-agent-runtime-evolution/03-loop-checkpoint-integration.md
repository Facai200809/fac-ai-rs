# 步骤 3：LoopEngine checkpoint 集成

> 文件：`src/agent/loop_engine.rs` + `src/agent/session.rs`
> 依赖：[步骤 1](./01-run-snapshot-model.md)、[步骤 2](./02-store-checkpoint.md)
> 对应契约：`agent-contract.md` §1（状态机）、§7（持久化时机）

---

## 目标

- `run()` 开头（持久化模式）从 checkpoint 恢复执行现场：`Budget`（turns/cost_usd）、`run_status`、消息窗口。
- `run_inner()` 每轮（StepEnd）组装 `CheckpointDelta` 统一调 `checkpoint()`，替换散落的 `save_msg` / `update_status` / `save_tool_execution`（写入口收口由步骤 8 完成，本步先切换主路径）。

## 模块结构

```
src/agent/
├── session.rs      ← [改] +restored 字段 + restore_from_snapshot()
└── loop_engine.rs  ← [改] run() 恢复逻辑 + run_inner StepEnd checkpoint
```

## 核心定义

```rust
// ── session.rs ──
pub struct Session {
    // ...现有字段...
    /// 恢复来源的 run 快照（None = 新会话）
    pub restored: Option<CheckpointRestore>,
}

impl Session {
    /// 从 checkpoint 恢复 Budget 与状态（status=waiting 时步骤 4/5 用）
    pub fn restore_from_snapshot(&mut self, r: CheckpointRestore) {
        self.restored = Some(r.clone());
        self.budget.turns = r.turn as usize;
        self.budget.cost_usd = r.cost_usd;
        // history 由调用方用 r.messages 填充（复用 ConversationHistory::extend）
    }
}

// ── loop_engine.rs ──
pub async fn run(&self, session: &mut Session, user_input: &str) -> anyhow::Result<LoopOutcome> {
    // ── 恢复：持久化模式从最新 checkpoint 恢复执行现场 ──
    if let Some(ref store) = self.store {
        if let Ok(restore) = store.load_checkpoint(session.config.max_context_window).await {
            session.restore_from_snapshot(restore);
        }
    }
    // ...user_msg 追加 + StepEnd 循环（见 run_inner）...
}

async fn run_inner(&self, session: &mut Session) -> anyhow::Result<LoopOutcome> {
    // 每轮末尾（FEEDBACK 之后）：
    //   let delta = CheckpointDelta {
    //       messages: collected_msgs,       // 本轮 assistant + tool_result
    //       tool_executions: collected_execs, // 本轮工具审计
    //       status: "running",
    //       turn: session.budget.turns as i32,
    //       cost_usd: session.budget.cost_usd,
    //       state: None,                    // 步骤 4 写入 suspended_calls
    //   };
    //   if let Some(ref store) = self.store { store.checkpoint(&delta).await?; }
}
```

## 调用关系

```
run() ──▶ store.load_checkpoint(n) ──▶ session.restore_from_snapshot()
run_inner() 每轮 StepEnd ──▶ 组装 CheckpointDelta ──▶ store.checkpoint(delta)
run() 末尾 ──▶ 最终状态并入最后一次 checkpoint（completed / budget_exhausted / waiting）
```

## 设计要点

1. **恢复是尽力而为的**：无快照（旧会话 / 首次）→ `load_checkpoint` 返回空 → 走现有 `load_from_db` 逻辑，Budget 归零（与现状一致，向后兼容）。
2. **checkpoint 频率 = 每轮一次**：单事务开销可控；长会话可后续优化为"阈值触发"，本期不做（`coding-rule.md` §10 未要求）。
3. **纯内存模式不受影响**：`store = None` 分支完全跳过恢复与 checkpoint，行为与现状一致。
4. **最终状态落盘**：`run()` 末尾把 `LoopOutcome` 映射为最终 `CheckpointDelta` 再 `checkpoint()` 一次（`agent-contract.md` §1 最终状态落盘），此时才写 `completed` / `budget_exhausted` / `waiting`。
