# 步骤 08：回归测试

> 文件：`src/test/unit/store.rs`（或既有 agent_store.rs）、`integration/`、`integration/mod.rs`
> 依赖：[02](./02-store-persist-and-read.md) — [06](./06-session-restore.md)

---

## 目标

覆盖分界排序、摘要落库/读取、二次压缩连续、恢复注入四类核心行为；集成用例必须在 `integration/mod.rs` 登记，否则无法编译执行（项目约定）。

## 测试清单

### 单测（`src/test/unit/`）

1. **重建分界排序回归**（活体 PG，`#[ignore]`）
   - 造一段历史：摘要点 `(sb, st)` + 摘要点后若干完整轮（每轮含同毫秒 `(assistant(tool_calls), tool_result)` 对）。
   - 调 `load_recent_messages(db, conv_id, N, Some((sb, st)))`：
     - 断言返回不含摘要点前坐标消息；
     - 断言摘要点 turn（含）之后的每对 `assistant` 严格排在 `tool` 前（id 决胜键仍生效）。
2. **无摘要回退**：`cutoff=None` 时与旧 `max_window_turns` 行为一致，不抽离既有窗口会话。

### 集成（`integration/`，登记进 `integration/mod.rs`）

3. **摘要随 checkpoint 同事务落库**
   - 触发 `maybe_compact`（可对超小阈值或注入短历史），断言 `chat_compaction_summaries` 出现一条 `(conversation_id, batch, turn, summary)`，坐标=触发轮。
   - 断言非压缩轮不产生第二条记录（`did_compact=false` 时 `summary=None`）。
4. **重建读取最后一条摘要**
   - 多次压缩后 `load_last_summary` 返回坐标最大的一条；`load_checkpoint` 的 `CheckpointRestore.summary` 与其一致、`messages` 只含摘要点后完整轮。
5. **恢复注入 + 二次压缩连续**
   - 用 `restore_from_snapshot` 恢复（带 summary），断言 `compaction_summary = Some(summary)`；
   - 再次 `maybe_compact`（历史超阈值），断言 `compact_history` 的摘要输入包含上次摘要（`prior_summary` 生效），新摘要承接。

### 既有调用点同步（新增参数导致的编译修复）

6. **同步 `test/unit/agent_store.rs:463`**：`load_recent_messages(&db, conv_id, 10)` 在 05 新增 `cutoff` 参数后须补传 `None`，否则编译失败。跑通既有 `load_recent_messages_…` 单测确认无行为回归。

## 验收

- `cargo check` 零错误。
- `cargo test --lib` 全绿（含既有回归）。
- 集成用例经 `integration/mod.rs` 登记后 `cargo test`（或指向该文件）通过。
- `cargo clippy` 无新增告警。
- `facai-selfcheck` 通过（含契约同步校验）。

## 设计要点

1. 集成用例须登记 `integration/mod.rs`（项目硬性约定，未登记无法编译）。
2. 活体 PG 用例 `#[ignore]`（对齐 `agent_store.rs` 既有约定），手动或 CI 提供 DB 时运行。
3. 分界测试重点是"配对不破"：同毫秒 `tool` 不得先于其 `tool_calls` 声明，这条直接守护 ADR-052 的硬约束。