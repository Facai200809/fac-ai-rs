# 步骤 3：checkpoint 唯一写入口扩展（artifact_paths 同事务追加）

> 文件：`src/agent/store.rs`、`src/agent/loop_engine.rs`（`persist_step` 签名）
> 依赖：[步骤 2](./02-migration-entity.md)（列与 entity 就位）
> 决策依据：ADR-028 决策 2/5（artifact_paths 追加写入）、Q4（DB 写入随 StepEnd checkpoint 同事务原子落库，SSE 事件不受影响即时发送）

---

## 目标

扩展唯一写入口 `ConversationContext::checkpoint()`：`CheckpointDelta` 新增 `artifact_paths: Vec<String>`（本轮新增产物路径），checkpoint 在既有单事务内追加写入 `chat_conversations.artifact_paths`——artifact 消息 + artifact_paths 与轮次消息**同事务原子落库**（ADR-028 Q4：随 StepEnd 统一提交，遵守 `coding-rule.md` §10.1 唯一写入口红线）。

---

## 模块结构

```
src/agent/
├── store.rs          ← CheckpointDelta.artifact_paths + checkpoint() 事务内追加步骤
└── loop_engine.rs    ← persist_step 签名新增 artifact_paths 参数（薄封装透传）
```

---

## 核心定义

### 1. `CheckpointDelta` 新增字段（store.rs）

```rust
/// 一轮 checkpoint 的写入载荷（LoopEngine 在 StepEnd 组装）
pub struct CheckpointDelta {
    /// 本轮新增消息：(消息, batch, turn) 三元组；用户输入消息 batch = Some / turn = None
    pub messages: Vec<(Message, Option<i32>, Option<i32>)>,
    /// 本轮工具执行审计
    pub tool_executions: Vec<ToolExecRecord>,
    /// 本轮新增产物路径（workspace 相对路径，追加到 chat_conversations.artifact_paths）
    pub artifact_paths: Vec<String>,
    // ... status / batch / turn / total_turns / cost_usd / state 不变
}
```

### 2. `checkpoint()` 事务内追加步骤（store.rs，第 4 步「会话状态同步」扩展）

```rust
pub async fn checkpoint(&self, delta: &CheckpointDelta) -> anyhow::Result<()> {
    let tx = operator::begin(&self.db).await?;
    // 1. 消息落盘（不变）
    // 2. 工具审计落盘（不变）
    // 3. run 快照 upsert（不变）
    // 4. 会话状态同步 + artifact_paths 追加（同事务）：
    //    a) status / total_turns / total_cost_usd / updated_at 更新（既有 update_many 不变）
    //    b) 若 delta.artifact_paths 非空：
    //        - 事务内 SELECT 当前 artifact_paths（conversation_id + deleted_at IS NULL）
    //        - 合并 = 当前 + delta.artifact_paths（顺序追加，不去重）
    //        - update_many 写回合并结果 + updated_at
    // 5. tx.commit()
}
```

### 3. `persist_step` 签名扩展（loop_engine.rs）

```rust
/// StepEnd 持久化（唯一写入口 checkpoint() 的薄封装）
async fn persist_step(
    &self,
    session: &Session,
    messages: Vec<(Message, Option<i32>, Option<i32>)>,
    execs: Vec<ToolExecRecord>,
    artifact_paths: Vec<String>,   // 新增：本轮产物路径
    status: &'static str,
    state: Option<serde_json::Value>,
) -> anyhow::Result<()> { ... }    // 内部组装 CheckpointDelta 时填充 artifact_paths
```

> 同步适配：`run_inner` / `consume_and_replay` 的既有 `persist_step` 调用点补 `artifact_paths: Vec::new()`（或 `vec![]`）；`run()`（loop_engine.rs L308 附近）与 `resume_loop()`（L457 附近）两处**直接构造 `CheckpointDelta`**（不经 persist_step）的调用点同样补 `artifact_paths: Vec::new()`——本步骤只保证签名编译，三动作的实际收集在步骤 4 落地。

---

## 调用关系

```
run_inner（StepEnd）── persist_step(session, messages, execs, artifact_paths, "running", None)
                          │
                          ▼
                   ConversationContext::checkpoint(&CheckpointDelta{ ..., artifact_paths })
                          │  单事务
                          ├─ chat_messages 插入（artifact 消息在本批 messages 里）
                          ├─ agent_tool_executions 插入
                          ├─ agent_run_snapshots upsert
                          └─ chat_conversations
                               ├─ status / total_turns / total_cost_usd / updated_at
                               └─ artifact_paths = array_cat(既有, 本轮新增)（若非空）
```

---

## 设计要点

1. **为何在 checkpoint 内做「SELECT → 合并 → Set」而非 `array_append` 表达式**：sea-orm `update_many` 的 `col_expr` 对 PG 数组拼接表达式（`array_cat(artifact_paths, ?)`）的参数绑定在 sea-query 层支持不稳，且 `Expr::cust` 无法安全内插运行时路径。改为事务内先读后写：单事务内 SELECT 到的是已提交值，合并后 Set 整列——同事务原子性不变（任一失败整体回滚），实现路径最确定。**并发前提**：agent 对同一 conversation 的运行是串行的（`status = running` 拦截并发 run，worker 每 conversation 单 job），checkpoint 是该列唯一写者，SELECT→Set 不存在丢失更新。若实现阶段验证 `Expr::cust_with_values("array_cat(artifact_paths, ?::text[])", ...)` 绑定顺利，可作为等价优化替换。

2. **只追加不去重**：ADR-028 决策 5「每次 write_file 完整成功后追加一条」——同一路径写两次会产生两条记录，语义是「写入事件索引」而非「文件唯一清单」，前端展示按需去重（决策 7 已确认冗余量级可忽略）。去重会引入「已存在判断」的额外查询，一期不做。

3. **崩溃语义（Q4 决策的落点）**：事件侧始终即时发送（步骤 4，不依赖事务）；DB 侧 artifact 消息 + artifact_paths 随 StepEnd checkpoint 同事务——崩溃时要么全有要么全无，审计链完整（与轮次消息同语义）。`write_file` 成功到 StepEnd 之间崩溃 → 事件已发但 DB 未登记（毫秒级窗口，Q4 已确认接受；前端可凭 SSE 事件即时展示，刷新后以 artifact_paths 为准）。

4. **`persist_step` 是唯一透传口**：所有运行期 checkpoint 都经 `persist_step`，因此只在它上面加参数即可覆盖 EndTurn / BudgetExhausted / 终止工具 / StepEnd / replay 全部路径；`run()` 与 `resume_loop()` 末尾「最终状态落盘」各有一处**直接构造 `CheckpointDelta`**（loop_engine.rs L308 / L457，不经 persist_step），两处都需补 `artifact_paths: Vec::new()`（review 修订：原计划只提 run_core 一处，实际有两处）——最终状态 checkpoint 只写状态，不重复追加（路径已在各 StepEnd 追加过）。

5. **纯内存模式不受影响**：`store = None` 时 `persist_step` 早退，artifact_paths 参数只是未使用的入参，零成本。
