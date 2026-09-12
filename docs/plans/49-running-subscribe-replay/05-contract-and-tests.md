# 步骤 5：行为契约更新 + 测试

> 文件：`spec/api-contract.md`（+ 新增 `src/test/` 用例）
> 依赖：[步骤 3](./03-agent-turn-lifecycle.md)、[步骤 4](./04-gateway-subscribe-resync.md)（全部行为落定后收口）

---

## 目标

把"运行态订阅补发"行为固化为契约，并为各环节补充测试（归口 `src/test/`），确保 `cargo test` 通过即验证机制闭环。

---

## 模块结构

```
spec/api-contract.md   ← SSE / chat stream 行为契约更新（§流式端点补发语义）
src/test/
└── run_subscribe_replay/  ← 测试归口目录
    ├── mod.rs
    ├── turn_stream_primitives.rs   ← 覆盖步骤 1
    ├── agent_lifecycle.rs          ← 覆盖步骤 3
    └── gateway_resync.rs           ← 覆盖步骤 4
```

---

## 核心定义（契约要点）

```markdown
### GET /chat/stream（订阅）
- 建立订阅后，若会话处于**运行态（status=running）**：
  - **必发**一条 `RUN_STARTED`（runId 取自当前 run 元数据，与实时流一致）；
  - 若存在未落盘单 turn 事件流，按其序**原样重放**该 turn 已产生的事件（跳过流内重复的 RUN_STARTED）；
  - 随后按序收到**实时增量**，直到 `RUN_FINISHED` / `RUN_ERROR` 关闭流。
- 若会话**非运行态**：不补发任何事件，仅保持连接（前端经 REST 拉取已落盘历史）。
- 采用 Redis Stream：实时与补发同源；多实例经由独立 XREAD（广播）各收全量，不使用 consumer group。
- 不发送 `MESSAGES_SNAPSHOT`；已落盘历史消息不外发（前端 REST 拉取）。
```

---

## 测试要点（伪代码用例）

```rust
// turn_stream_primitives.rs（步骤 1，可用 local Redis 或 mock 连接）
#[tokio::test]
async fn xadd_xrange_roundtrip() {
    // xadd 两条 → xrange_all 顺序取回且载荷一致
}

#[tokio::test]
async fn exists_del_lifecycle() {
    // 不存在 → xadd 后 exists=true → del 后 exists=false
}

#[tokio::test]
async fn run_meta_set_get_del() {
    // set_run_meta → get_run_meta 取回同 runId → del_run_meta → None
}

// agent_lifecycle.rs（步骤 3）
#[tokio::test]
async fn turn_end_stream_cleared_after_persist() {
    // 模拟一个 turn：XADD 若干 → after_step_commit → turn stream 被 del
}

// gateway_resync.rs（步骤 4）——集成（真实 Redis + axum 流）
#[tokio::test]
async fn running_subscribe_replays_uncommitted() {
    // 预置 run_meta + 单 turn stream（未落盘 delta）→
    // 订阅 running 会话 → 断言首条为 RUN_STARTED、随后为重放 delta
}

#[tokio::test]
async fn non_running_subscribes_without_resync() {
    // 非 running → 断言不出现 RUN_STARTED / delta，仅就绪 + keep-alive
}

#[tokio::test]
async fn running_with_empty_stream_still_emits_run_started() {
    // run_meta 存在但 turn stream 为空 → 仍收到 RUN_STARTED，无 delta
}
```

---

## 涵盖的验收场景

- [ ] 运行态订阅：`RUN_STARTED`（必发）+ 未落盘 delta 原样重放 + 后续实时增量不重不漏；
- [ ] 运行态但未落盘流为空：仅 `RUN_STARTED`，无 delta；
- [ ] 非运行态订阅：不补发，前端走 REST；
- [ ] turn end 落库后删流（未落盘推进）、会话停止清 stream + run_meta；
- [ ] TTL 兜底：异常未删时短 TTL 回收；
- [ ] 多 gateway 实例：独立 XREAD 广播各收全量；
- [ ] `cargo build && cargo test` 全绿、无依赖方向越界。

---

## 设计要点

1. **契约经 `/facai-contract` 同步**：本步更新 `spec/api-contract.md` 的 stream 端点补发语义；无新表/无新端点，`database-contract` / `migration-contract` 无改动（复用 `conversation.status`）。
2. **测试归口红线**：测试一律放 `src/test/`，不改业务源码散落测试（test-rule §1）；桥接含网络 IO 的，集测标注 `selfcheck:ignore-coverage` 同现有 `sse.rs`。
3. **复用现有测试基建**：真实 Redis 集成用例沿用项目既有测试连接准备方式；不另造 mock 框架。
4. **验收命令**：`cargo build && cargo test`；依赖方向自检（`grep use crate::agent` in `src/shared/` 应无输出）。
5. **契约一致性**：补发语义与 ADR-049（决策 1/4/5）逐条对齐，配合 `/facai-selfcheck` 自动检测 + `/facai-review` 独立审读确认无冲突。