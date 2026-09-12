# 收到消息先立即保存用户消息（ADR-048 实施计划）

## Context

**现状**：用户 POST /chat 发消息时，用户消息不立即写入 `chat_messages` 表——网关只把 `input_text` 写入 `agent_run_jobs` 队列；真正的落盘发生在 LoopEngine 的首个 StepEnd checkpoint（或 stopped/failed 安全点）。这导致「用户已发出消息但 message 表查不到」的窗口期。

**目标**：收到消息时（POST /chat）立即将用户消息保存进 `chat_messages`，前端可立刻拉到。

**方案**：POST /chat 在写 job 的**同一事务**中落盘用户消息；LoopEngine 侧保留「幂等兜底」——检测到恢复历史已含该消息（POST 已落盘）则不重复写，未落盘（直接调 run 的非 POST 路径，如测试）则保持旧行为兜底落盘。这样生产路径即时落盘、非 POST 路径消息不丢、不双写，且现有直接调 `engine.run()` 的测试语义不变。

## 关键设计点

1. **用户消息坐标**：`batch = run_snapshot.batch + 1`（无快照 → 1），`turn = None`。与 run_core `start_batch()` 后取到的 batch 一致（POST 读快照与 worker 恢复快照之间无并发写者：`has_unclosed_job` + `status=running` 拦截）。不写快照本身（快照仍由 checkpoint 维护）。
2. **防双写**：POST 落盘的消息会被 `load_checkpoint` 恢复进 `session.history`（`restore_from_snapshot` 把恢复消息并入历史，见 session.rs L337-369）；run_core 据此判断「历史最后一条 user 消息文本 == effective_input」→ 已落盘，不再 append / 不再 seed。
3. **失败一致性**：消息 + job 同一事务，任一失败整体回滚 → 前端收到 5xx 可重试，不会出现「job 已入队但消息丢失」。
4. **resume 不落盘**：resume 不新增用户消息，仅 run 模式落盘。

## 改动文件

### 1. src/gateway/handler/business/chat.rs（核心）

`chat_run` 中，把 job 入队（现 L98-116 单条 `operator::insert`）改为事务：

```rust
let tx = operator::begin(&state.db).await?;

// 收到消息先即时保存用户消息（ADR-048）：run 模式 + 有输入时，与 job 同事务落盘。
// 坐标 batch = run_snapshot.batch + 1（无快照 → 1）、turn = None；LoopEngine 恢复历史检测到
// 该消息后幂等跳过（不重复写）。resume 不新增用户消息。
if job_type == "run" {
    if let Some(text) = &input_text {
        let next_batch = run_snapshot::Entity::find()
            .filter(run_snapshot::Column::ConversationId.eq(conversation_id))
            .filter(run_snapshot::Column::DeletedAt.is_null())
            .one(&tx)
            .await?
            .map(|s| s.batch + 1)
            .unwrap_or(1);
        let user_msg = Message::user(text.clone());
        let active = message::ActiveModel {
            tenant_id: Set(auth.tenant_id),
            conversation_id: Set(conversation_id),
            role: Set("user".into()),
            content: Set(serde_json::to_value(&user_msg.content)?),
            token_count: Set(None),
            batch: Set(Some(next_batch)),
            turn: Set(None),
            ..Default::default()
        };
        message::ActiveModel::insert(active, &tx).await?;
    }
}

let job = run_job::ActiveModel::insert(active, &tx).await?;
tx.commit().await?;
```

- 复用 `Message::user`（shared/schema/chat.rs L152）构造 content，与 checkpoint 落盘格式一致。
- 需要新增 import：`run_snapshot`、`message`、`Message`、`sea_orm::ActiveModelTrait`（事务内 insert 用 `ActiveModelTrait::insert`，注意 `operator::insert` 只接受 `&DatabaseConnection`，不接受事务）。
- 错误经已有 `From<anyhow::Error> for ApiError`（gateway/error.rs L68）自动转换。

### 2. src/agent/loop_engine.rs（幂等兜底）

抽一个 helper（模块内函数）：

```rust
/// 判断用户输入是否已随 POST /chat 即时落盘并被 checkpoint 恢复进历史。
/// 已落盘 → 无需再 append / seed（避免重复写）；未落盘（直接调 run 的路径）→ 调用方兜底。
fn user_input_in_history(session: &Session, effective_input: &str) -> bool {
    session
        .history
        .messages
        .iter()
        .rev()
        .find(|m| matches!(m.role, MessageRole::User))
        .and_then(|m| m.content.iter().find_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        }))
        .is_some_and(|t| t == effective_input)
}
```

改两处：

- **run_core seed 构造**（现 L488-493）：`if has_input { ... }` 内加判断——
  `let already = self.store.is_some() && user_input_in_history(session, effective_input);`
  仅当 `!already` 时才 `session.append` + `seed_messages.push`（保持旧行为兜底）。非持久化模式（store None）恒 append（repl 无 DB 恢复，不能依赖历史比较）。
- **run() 入口即停分支**（现 L380-386）：`if !effective_input.is_empty()` 内同样判断——已落盘则只 `start_batch()`（保证 stopped 快照坐标），不 append 不 push delta；未落盘则维持现状（append + delta push，随 stopped checkpoint 兜底落盘）。

run_inner 的 seed_messages 消费逻辑**不动**（首轮 checkpoint / LLM 失败 / 停止安全点已天然兼容：POST 路径 seed 为空，非 POST 路径 seed 非空）。

### 3. 测试

- **不改**：`src/test/unit/loop_engine.rs` 持久化测试（resume batch / 部分挂起）、`src/test/integration/chat_stop_smoke.rs`（入口即停断言 1 条 user 消息）——都直接调 `engine.run()/chat()`，走兜底路径，语义不变。
- **新增**：`src/test/unit/chat_handler.rs` 加 `extract_input_text` 已有；POST 落盘属 DB 集成路径，由活体 PG 的 chat_sse/chat_stop 冒烟覆盖（可选用例：POST 后 message 表即时出现 1 条 user 消息、batch=1）。

### 4. 契约文档

- `spec/agent-contract.md`：§7 持久化策略、§2 停止收口（L105「首轮即停时用户消息不能丢」）、LLM 失败兜底（L127 seed_messages）三处补充「用户消息已由 POST /chat 即时落盘，LoopEngine 检测到历史已含则幂等跳过；非 POST 路径仍由 checkpoint 兜底」。
- `decisions/048-user-message-immediate-save.md`：新建 ADR（背景 / 决策 / 双写防护 / 坐标一致性 / 失败语义），并同步 `decisions/README.md` 索引。
- `coding-rule.md` §10.1 红线仅约束 LoopEngine 循环体内，gateway 落盘不违反；可在 §10.1 补一行说明（可选）。

## 验证

1. `cargo build`（或 `cargo check`）通过。
2. `cargo test` 跑单元测试（loop_engine / chat_handler / session 等）全绿。
3. 活体 PG 手动跑 `#[ignore]` 集成：`cargo test --test '*' -- --ignored` 中的 resume batch、chat_stop_smoke（入口即停仍 1 条 user 消息）。
4. 契约自查：`facai-selfcheck` 或人工核对 spec/agent-contract.md 与 decisions 同步。
