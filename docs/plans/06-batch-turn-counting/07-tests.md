# 步骤 7：测试

> 文件：`src/test/unit/session.rs`、`src/test/unit/loop_engine.rs`、`src/test/unit/context.rs`、`src/test/unit/agent_store.rs`、`src/test/unit/stream_event.rs`、`src/test/integration/checkpoint_smoke.rs`
> 依赖：[步骤 1](./01-budget-batch-counting.md) 至 [步骤 6](./06-observability-display.md)

---

## 目标

覆盖 batch 计数的全部行为面：内存计数语义、输入边界触发（含 resume）、消息坐标、窗口裁剪、checkpoint 写读、事件流信封、恢复现场；适配既有断言（turn 语义变化影响 checkpoint_smoke 等）。

---

## 模块结构

```
src/test/unit/
├── session.rs               ← [改] Budget.start_batch 语义用例
├── loop_engine.rs           ← [改] +跨输入 batch 递增 / resume 不触发新 batch / 挂起恢复 replay 坐标用例
├── context.rs               ← [改] +跨 batch 窗口裁剪用例
├── agent_store.rs           ← [改] +checkpoint batch / total_turns 落盘与恢复用例
├── stream_event.rs          ← [改] +envelope batch 字段用例
└── mod.rs                   ← [改] 模块登记（如新增文件）
src/test/integration/checkpoint_smoke.rs  ← [改] 断言适配 (batch, turn) 恢复
```

---

## 测试用例清单

### 1. `unit/session.rs`（Budget / Session 计数）

| 用例 | 断言 |
|------|------|
| `start_batch_首次输入batch为1` | `budget.batch == 1`、`turns == 0`、`total_turns == 0` |
| `start_batch_多次输入batch递增turn归零` | 第 3 次 start_batch 后：`batch == 3`、`turns == 0`、`total_turns` 保持（累计只由 consume 增加） |
| `consume_累加turns与total_turns` | 同一 batch 内 consume×3：`turns == 3`、`total_turns == 3`；start_batch 后 consume×2：`turns == 2`、`total_turns == 5` |
| `is_within_按batch内turn熔断` | `max_turns == 2`：batch 内第 2 轮后 `is_within() == false`（跨 batch 重新计数，验证显式上限按 batch 内相对生效） |
| `restore_from_snapshot_恢复batch与total_turns` | 快照 `batch=2, turn=1, total_turns=6, cost=0.5` → `budget` 四值全部还原 |
| `restore_from_snapshot_旧快照batch0归一为1` | `restore.batch == 0` → `budget.batch == 1` |

### 2. `unit/loop_engine.rs`（输入边界触发）

| 用例 | 断言 |
|------|------|
| `run_首次输入开启batch1` | mock provider 一轮 EndTurn：`budget.batch == 1`、`turns == 1`、消息 turn 从 0 起 |
| `run_第二次输入batch递增turn归零` | 同 session 两次 run（新输入）：第二次 `budget.batch == 2`、首轮 `turn == 0`；两批消息 `(batch, turn)` 坐标正确 |
| `run_空输入不触发batch` | `run(session, "")`（非 Waiting）：`batch` 不变 |
| `resume_用户回复不触发新batch` | 挂起（Waiting）后 `resume(decisions)`：batch 不变、replay 消息 `(batch = 原值, turn 从原值起递增)`；继续 step loop 同 batch 内递增 |
| `resume_部分挂起replay坐标正确` | 部分恢复（仅部分决策提交）：replay 消息坐标、`ToolExecRecord.batch` 均落在原 batch |
| `budget_exhausted_返回batch内轮次` | `LoopOutcome::BudgetExhausted.turns` == 当前 batch 内轮次 |

### 3. `unit/context.rs`（窗口裁剪）

| 用例 | 断言 |
|------|------|
| `trim_to_window_跨batch复合坐标` | 消息序列：batch1 turn0..5 + batch2 turn0..3，`max_turns=4` → 保留 batch2 全部 + batch1 的 turn4/5（按 (batch,turn) 后 4 个坐标），旧实现会错误保留 batch1 末 4 个 turn |
| `trim_to_window_旧数据batchNone` | `batch = None` 消息按 `(None, turn)` distinct，行为与旧版本一致 |

### 4. `unit/agent_store.rs`（checkpoint 写读）

| 用例 | 断言 |
|------|------|
| `checkpoint_消息与审计写batch列` | delta 含 `(msg, Some(2), Some(0))` + exec.batch=2 → DB 行 batch 列 = 2 |
| `checkpoint_快照写batch与total_turns` | 快照行 `batch == delta.batch`、`total_turns == delta.total_turns`、`turn == delta.turn` |
| `checkpoint_conversation累计total_turns` | `chat_conversations.total_turns == delta.total_turns`（累计语义保持） |
| `load_checkpoint_恢复新字段` | 恢复 `CheckpointRestore.batch / total_turns` 与快照一致 |

### 5. `unit/stream_event.rs`（事件信封）

| 用例 | 断言 |
|------|------|
| `envelope_携带batch与turn` | `StreamEventEnvelope::new(..., 2, 3, ...)` → `batch == 2`、`turn == 3`；JSON 含 `"batch":2` |
| `set_coord_更新坐标` | `set_coord(2, 5)` 后 emit → envelope 坐标 = (2, 5) |

### 6. `integration/checkpoint_smoke.rs`（既有适配）

| 用例 | 变更 |
|------|------|
| `sample_delta` 构造 | 增加 batch / total_turns 字段（如 batch=1、total_turns 与 turn 同步） |
| 恢复断言 | `restore.turn` 语义改为 batch 内相对，断言值按新坐标调整；`total_turns` 断言新增 |

### 7. `tmp/checkpoint.rs`（编译适配，`#[ignore]` 草稿用例仍须编译）

| 用例 | 变更 |
|------|------|
| `sample_delta` / 各断言 | `CheckpointDelta` 元组 `(Message, Option<i32>)` → `(Message, Option<i32>, Option<i32>)` 同步；`Message::with_turn` 可保留（batch=None 兼容）或改 `with_coord`；恢复断言补 batch / total_turns |

> 依据：`test/tmp/` 用例虽 `#[ignore]` 不自动运行，但 `cargo test --lib` 仍编译全量 test 模块，类型变更后不同步会导致编译失败。

---

## 设计要点

1. **断言锚定「语义」而非「实现」**：用例围绕 ADR-006 的可观测语义（batch 递增、turn 归零、累计保持、坐标落盘），不耦合内部结构，后续重构可安全演进。
2. **显式上限按 batch 内相对生效**（用例 1 的 `is_within`）：验证 ADR-006「max_turns 显式配置时仍按 batch 内相对轮次生效」的承诺——每批次获得完整配额，而非跨批次累计。
3. **`run(session, "")` 空输入用例**：守护「resume 路径不重复触发 batch」与「非输入场景不误触」两条边界（步骤 4 设计要点 1/2）。
4. **旧快照归一化用例**：`restore.batch == 0 → budget.batch == 1`，守护存量数据升级路径（步骤 5 设计要点 2）。
