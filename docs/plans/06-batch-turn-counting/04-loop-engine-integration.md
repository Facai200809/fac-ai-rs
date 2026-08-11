# 步骤 4：LoopEngine 集成（batch 边界触发 + CheckpointDelta 扩展）

> 文件：`src/agent/loop_engine.rs`、`src/agent/store.rs`（类型定义部分）
> 依赖：[步骤 1](./01-budget-batch-counting.md)、[步骤 2](./02-message-batch-coordinate.md)

---

## 目标

LoopEngine 在唯一输入边界触发 `start_batch()`：仅 `run()` 收到非空 `user_input` 时。ask_user 挂起恢复（`resume()` → `run("")` 的 `Waiting` 状态）**不触发** start_batch，恢复回放轮次继续在原 batch 内递增（ADR-006 修订 2026-08-11）；消息、工具审计、checkpoint 载荷全部携带 batch 坐标；`CheckpointDelta` / `ToolExecRecord` / `CheckpointRestore` 类型扩展（实现适配在步骤 5）。

---

## 模块结构

```
src/agent/loop_engine.rs   ← [改] run()/resume() 边界；dispatch_tools/execute_single_tool 签名；persist_step；消息 with_coord
src/agent/store.rs         ← [改] 类型定义：ToolExecRecord / CheckpointDelta / CheckpointRestore 加 batch / total_turns
```

---

## 核心定义

```rust
// store.rs——类型扩展（本步骤只改定义，checkpoint 实现适配在步骤 5）

/// 一条工具执行审计记录（checkpoint 内批量写入）
pub struct ToolExecRecord {
    /// 所属批次（1 起）
    pub batch: i32,            // [新]
    /// 所属轮次（batch 内相对）
    pub turn: i32,
    /* 其余字段不变 */
}

/// 一轮 checkpoint 的写入载荷（LoopEngine 在 StepEnd 组装）
pub struct CheckpointDelta {
    /// 本轮新增消息：(消息, batch, turn) 三元组；用户输入消息 batch = Some / turn = None
    pub messages: Vec<(Message, Option<i32>, Option<i32>)>,   // [改] 由 (Message, Option<i32>) 扩展
    /// 本轮工具执行审计
    pub tool_executions: Vec<ToolExecRecord>,
    /// 会话状态：running / waiting / completed / budget_exhausted
    pub status: &'static str,
    /// 当前批次（Budget.batch）
    pub batch: i32,            // [新]
    /// 当前 batch 内轮次（Budget.turns）
    pub turn: i32,
    /// 会话级累计轮次（Budget.total_turns）
    pub total_turns: i32,      // [新]
    /// 已消耗成本（Budget.cost_usd）
    pub cost_usd: f64,
    /// 扩展状态（挂起调用清单等）
    pub state: Option<serde_json::Value>,
}

/// checkpoint 的对称读结果——崩溃恢复的执行现场
pub struct CheckpointRestore {
    pub status: String,
    /// 当前批次（恢复 Budget.batch）
    pub batch: i32,            // [新]
    /// batch 内轮次（恢复 Budget.turns）
    pub turn: i32,
    /// 会话级累计轮次（恢复 Budget.total_turns）
    pub total_turns: i32,      // [新]
    pub cost_usd: f64,
    pub state: Option<serde_json::Value>,
    pub messages: Vec<Message>,
}
```

```rust
// loop_engine.rs——run() 输入边界（伪代码）

pub async fn run(&self, session: &mut Session, user_input: &str) -> anyhow::Result<LoopOutcome> {
    // ── INIT：恢复执行现场（Budget.batch / turns / total_turns / cost）──
    if let Some(ref store) = self.store {
        let restore = store.load_checkpoint(session.config.max_context_window).await?;
        session.restore_from_snapshot(restore);
    }

    // ── batch 边界（ADR-006 唯一触发点，修订 2026-08-11）──
    // 仅非空用户输入触发 start_batch；Waiting（ask_user 恢复）不再触发，
    // 恢复回放轮次继续在原 batch 内递增，保持同一用户输入的 batch 连续性
    let has_input = !user_input.is_empty();
    if has_input {
        session.start_batch();   // batch +1、turn 归 0
    }

    // ── 挂起恢复：消费决策并重放（replay 轮次 = 原 batch 内当前 turns 起）──
    if session.run_status == RunStatus::Waiting && self.consume_and_replay(session).await? {
        return Ok(LoopOutcome::Suspended { /* 不变 */ });
    }

    // ── 追加用户输入 ──
    let mut seed_messages: Vec<(Message, Option<i32>, Option<i32>)> = Vec::new();
    if has_input {
        let user_msg = Message::user(user_input);
        session.append(user_msg.clone());
        seed_messages.push((user_msg, Some(session.budget.batch as i32), None));
    }

    let outcome = self.run_inner(session, seed_messages).await?;
    /* 最终状态落盘：CheckpointDelta 填 batch / turn / total_turns（与 run_inner 内 persist_step 同源） */
    Ok(outcome)
}
```

```rust
// loop_engine.rs——run_inner / dispatch / persist_step（伪代码）

async fn run_inner(&self, session: &mut Session, mut seed_messages: Vec<(Message, Option<i32>, Option<i32>)>) -> anyhow::Result<LoopOutcome> {
    loop {
        let batch = session.budget.batch;
        let turn = session.budget.turns;

        // 事件 sink 坐标（步骤 6 实现 set_coord，本步骤调用）
        self.event_sink.set_coord(batch, turn);

        let hook_ctx = HookContext { session_id: ..., conversation_id: ..., batch, turn };
        /* ... 推理、空响应防御不变 ... */

        let assistant_msg = response.to_message().with_coord(batch as i32, turn as i32);

        /* ... delta_messages 元组为 (Message, Option<i32>, Option<i32>) ... */
        delta_messages.push((assistant_msg.clone(), Some(batch as i32), Some(turn as i32)));

        /* ... 终止判断不变 ... */

        let ctx = session.tool_context();   // 已携带 batch
        let (tool_results, execs) = self.dispatch_tools(&response.tool_calls, &ctx, batch, turn).await?;
        /* ... 挂起检测不变；FEEDBACK 消息用 with_coord(batch, turn) ... */

        self.persist_step(session, delta_messages, delta_execs, "running", None).await?;
    }
}

/// 工具调度（签名携带 batch，透传审计记录）
async fn dispatch_tools(&self, calls: &[ToolCall], ctx: &ToolContext, batch: usize, turn: usize)
    -> anyhow::Result<(Vec<ToolResult>, Vec<ToolExecRecord>)> { ... }

/// 执行单个工具（batch 写入 ToolExecRecord.batch）
async fn execute_single_tool(hooks, registry, call, ctx, batch: usize, turn: usize)
    -> (ToolResult, ToolExecRecord) { ... }

/// StepEnd 持久化（CheckpointDelta 填 batch / total_turns）
async fn persist_step(&self, session: &Session, messages, execs, status, state) -> anyhow::Result<()> {
    let delta = CheckpointDelta {
        messages,
        tool_executions: execs,
        status,
        batch: session.budget.batch as i32,
        turn: session.budget.turns as i32,
        total_turns: session.budget.total_turns as i32,
        cost_usd: session.budget.cost_usd,
        state,
    };
    store.checkpoint(&delta).await?;
}
```

```rust
// loop_engine.rs——consume_and_replay 适配（伪代码要点）

// 进入时 session 保持原 batch（ask_user 恢复不触发 start_batch）
// replay 轮次 = session.budget.turns（原 batch 内继续递增，consume 后递增）
let batch = session.budget.batch;
let turn = session.budget.turns as i32;
// 注入消息：Message::tool_result(...).with_coord(batch, turn)
// ToolExecRecord { batch, turn, ... }
// persist_step 不变（新字段自动带上）
```

---

## 调用关系

```
用户输入 ──▶ run(user_input) ──▶ start_batch ──▶ run_inner ──▶ with_coord(batch, turn) ──▶ persist_step
ask_user 回复 ──▶ resume(decisions) ──▶ run("") ──▶ (Waiting) 不触发 start_batch ──▶ consume_and_replay
                                                                                       │ replay turn = 原 batch 内当前值起
                                                                                       ▼
                                                                   continue step loop（原 batch 内继续）
```

---

## 设计要点

1. **start_batch 必须发生在 checkpoint 恢复之后**：`resume()` 通过 `run("")` 复用主流程，`run()` 先 `load_checkpoint` 恢复快照（会把内存 batch/turns 覆盖为快照值），再在输入边界触发 `start_batch`，顺序颠倒会导致恢复值被错误累加。`resume()` 自身不做计数，避免与 `run()` 双重触发。
2. **Waiting 状态不再触发 start_batch**（ADR-006 修订 2026-08-11）：恢复流程的唯一入口是 `resume()`（写决策 → `run("")`），此时 `run_status == Waiting`；但 ask_user 回复是对同一用户输入内工具挂起的后续决策，属同一用户意图的延续，不应割裂 batch。因此 `start_batch` 仅由 `has_input` 触发，Waiting 状态不再纳入条件。replay 轮次继续在原 batch 内从当前 `session.budget.turns` 递增。
3. **边界情形——Waiting 无决策**：`run("")` 进入后 Waiting 但决策表为空 → `consume_and_replay` 返回 true → 直接返回 Suspended。此时无 start_batch、无实际推理——batch 号保持原值，语义正确（无新输入发生）。
4. **CheckpointDelta.messages 元组扩展为三元组**：用户输入消息需要落盘 batch（`(msg, Some(batch), None)`），仅靠 `msg.batch` 字段也可行（Message 已带 batch），但显式三元组与既有 `(Message, Option<i32>)` 模式对齐，diff 最小且保持「落盘坐标显式声明」的既有风格。本步骤与步骤 5 按同一元组类型协同。
5. **`total_turns` 随每次 checkpoint 投影**：`conversation.total_turns` 始终写 `Budget.total_turns`（累计），保证 DB 展示字段语义不因 turn 归零而退化；`BudgetExhausted` 分支的 `turns` 字段（LoopOutcome）保持 batch 内相对值，语义一致。
6. **所有 `with_turn` 调用点替换为 `with_coord`**（run_inner 助手消息、tool_result 注入、consume_and_replay 三处），`with_turn` 保留但仅测试/网关路径可用，避免遗漏坐标。
