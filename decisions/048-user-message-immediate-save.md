# ADR-048：用户消息收到即落盘（POST /chat 同事务保存）

> **状态**：Accepted
> **日期**：2026-09-12
> **取代**：（无）
> **被取代**：（无）
> **关联决策**：ADR-014（Gateway Chat 异步调度）、ADR-025（协作式停止）、ADR-006（批次轮次计数）

---

## 背景与问题

- 用户 POST /chat 发消息开启一轮对话时，用户消息**不立即**写入 `chat_messages` 表：
  网关只把 `input_text` 写入 `agent_run_jobs` 队列；真正的落盘发生在 LoopEngine 的
  首个 StepEnd checkpoint（或 stopped/failed 安全点）。
- 这产生「用户已发出消息但 message 表查不到」的窗口期：前端无法立即拉到用户消息，
  中断 / 轮次未跑出首个 checkpoint 时，用户消息长时间不可见。
- 需改为：**收到消息先立即保存用户消息**，与 job 入队同事务原子提交。

## 决策

- **POST /chat 即时落盘**：`chat_run` 处理 `job_type == "run"` 且 `input_text` 非空时，
  在写 `agent_run_jobs` 的**同一 DB 事务**内将用户消息写入 `chat_messages`；
  任一失败整体回滚——不会出现「job 已入队但消息丢失」，前端收到 5xx 可安全重试。
- **用户消息坐标**：`batch = run_snapshot.batch + 1`（无快照 → 1），`turn = None`，
  与 LoopEngine `start_batch()` 后取到的 batch 一致（POST 读快照与 worker 恢复快照之间
  无并发写者：`has_unclosed_job` + `status=running` 拦截）。不写 run 快照本身
  （快照仍由 checkpoint 维护）。
- **LoopEngine 幂等兜底**：POST 落盘的消息会被 `load_checkpoint` 恢复进 `session.history`；
  LoopEngine 据此判断「历史最后一条 user 消息文本 == effective_input」→ 已落盘，
  不再 `append` / 不再 seed（防双写）。未落盘路径（直接调 `engine.run()` 的非 POST 场景，
  如 repl / 测试）保持旧行为：由 checkpoint / 安全点兜底落盘，消息不丢。
- **resume 不落盘**：resume 不新增用户消息，仅 run 模式落盘。

## 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 方案 A：POST /chat 与 job 同事务落盘 + LoopEngine 历史检测幂等跳过 | 生产路径即时落盘；失败原子回滚；非 POST 路径消息不丢不双写；既有直调 `run()` 测试语义不变 | 需在 LoopEngine 加历史文本比对（弱约定：比对最后一条 user 文本） | **采纳** |
| 方案 B：POST 落盘 + LoopEngine 无条件跳过用户消息写入 | 实现最简 | 非 POST 路径（repl / 测试）用户消息将永久丢失，破坏既有兜底语义 | 放弃 |
| 方案 C：仅改 LoopEngine，首个 checkpoint 前提前落盘 | 不触碰网关 | 仍存在窗口期，未达「收到即落盘」目标 | 放弃 |

## 理由

1. **满足核心诉求**：用户消息在 POST 受理时即落盘，窗口期消除，前端可立即拉到。
2. **事务一致性**：消息与 job 同事务，失败整体回滚，避免「job 在而消息丢」的脏状态。
3. **不破坏既有语义**：幂等判断仅作用于持久化模式 + 历史已含场景；直接调 `run()` 的
   测试与 repl 路径保持 checkpoint 兜底，消息不丢、不双写。

## 正面后果

- 用户消息即时可见，前端可立即渲染用户输入，无需等待首个 checkpoint。
- 事务原子性保证消息与 job 同生共死，重试安全。
- LoopEngine 落盘逻辑对 POST 路径退化为「已落盘则跳过」，运行期零额外写放大。

## 负面后果与缓解

- **幂等依赖文本比对**：若历史最后一条 user 文本恰与当前输入相同（用户重复发同一条消息），
  会误判为已落盘而跳过。缓解：比对的是「恢复后的历史」——POST 路径已恢复真实消息，
  重复输入在首个 checkpoint 后仍会正常落盘（仅在 POST 落盘后的同轮恢复期内可能跳过，
  该消息本就已由 POST 写入，语义等价）。
- **resume 不落盘**：resume 场景用户消息由历史快照承载，不新增消息，符合「resume 不产生
  新输入」的既有语义。
- **测试需补充**：POST 落盘属 DB 集成路径，需活体 PG 冒烟验证（post_chat 后 message 表
  即时出现 1 条 user 消息、batch=1）。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-12 | 初次建档：用户消息改为 POST /chat 与 job 同事务即时落盘（batch = snapshot+1、turn = None），LoopEngine 历史检测幂等跳过，非 POST 路径保持 checkpoint 兜底 |
