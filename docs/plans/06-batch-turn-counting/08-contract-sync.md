# 步骤 8：行为契约同步（spec/ 四件套）

> 文件：`spec/database-contract.md`、`spec/agent-contract.md`、`spec/migration-contract.md`、`spec/api-contract.md`
> 依赖：[步骤 3](./03-db-migration.md)、[步骤 5](./05-store-checkpoint.md)
> 方法论：`/mas-contract`（ADR-006 为确定性决策，直接更新，无需询问）

---

## 目标

将 batch 计数语义同步进行为契约：表结构新列、索引变更、Budget / checkpoint / 消息坐标语义、事件流坐标、迁移清单、API DTO 字段。

---

## 更新清单

### 1. `spec/database-contract.md`

- **§5 表清单**：
  - `chat_messages` 业务字段追加 `batch`（批次号，1 起，NULL = 旧数据 / 未关联批次）；`turn` 语义注明「batch 内相对轮次」
  - `agent_tool_executions` 业务字段追加 `batch`（1 起，0 = 旧数据未划分）
  - `agent_run_snapshots` 业务字段追加 `batch`、`total_turns`（会话级累计轮次）；`turn` 语义注明「batch 内相对轮次」
- **§6 索引清单**：
  - `agent_tool_executions` 复合索引 `(conversation_id, turn)` → `(conversation_id, batch, turn)`（条目更新）

### 2. `spec/agent-contract.md`

- **Budget 预算追踪表**：`turns` 语义改「batch 内相对轮次」，新增 `batch`（批次号，从 1 起）、`total_turns`（会话级累计）；熔断条件 `max_turns` 仍按 turns 判定（batch 内配额）
- **循环语义**：run 收到非空用户输入时，**MUST** 开启新 batch（batch +1、turn 归 0）；ask_user 挂起恢复（Waiting 状态）**MUST NOT** 触发 batch 边界，恢复回放轮次继续在原 batch 内递增（ADR-006 修订 2026-08-11）；batch 内轮次从 0 起递增
- **§7 checkpoint 载荷**：`CheckpointDelta` 含 `batch` / `turn` / `total_turns`；`conversation.total_turns` 始终写会话级累计值；快照 `turn` 为 batch 内相对
- **消息 turn 语义**：`Message.turn` 为 batch 内相对轮次，新增 `Message.batch`；滑动窗口按 `(batch, turn)` 复合坐标裁剪
- **事件流**：`StreamEventEnvelope` 新增 `batch` 字段，`turn` 为 batch 内相对；`set_turn` 更名为 `set_coord(batch, turn)`
- **恢复语义**：`load_checkpoint` 恢复 batch / turn / total_turns；旧快照 batch=0 归一为 batch 1

### 3. `spec/migration-contract.md`

- 迁移清单追加 `m20260807_000002_batch_turn_counting`：三表加列 + 索引调整，注明 up/down 对称性

### 4. `spec/api-contract.md`

- `MessageRecord` 新增可选字段 `batch: Option<i32>`（1 起）；`turn` 语义注明 batch 内相对
- `Conversation.total_turns` 语义不变（会话级累计），明确标注
- 事件流 API（gateway 消费格式）：envelope JSON 新增 `batch` 字段

---

## 调用关系

```
spec/database-contract.md  ← 步骤 3 的列 / 索引
spec/agent-contract.md     ← 步骤 1/4/5 的语义与载荷
spec/migration-contract.md ← 步骤 3 的迁移命名
spec/api-contract.md       ← 步骤 2 的 DTO 字段
```

---

## 设计要点

1. **确定性更新，无需询问用户**：列、字段、语义全部由 ADR-006 与本文档显式决定，按 `mas-contract` 的「最新决策直接更新」路径执行；更新后运行 selfcheck 校验无 WARN。
2. **旧数据兼容须写入契约**：batch 列的 NULL / 0 归一化规则（旧消息视为 batch 1、旧快照归一为 1）是外部可观测行为，必须契约化，防止实现漂移。
3. **`total_turns` 双保险**：`chat_conversations.total_turns`（累计）与 `agent_run_snapshots.total_turns`（恢复现场）语义一致，契约中分别注明用途，避免后续误当 batch 内轮次使用。
