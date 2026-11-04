# ADR-061：LLM 调用 usage 计费记录

> **状态**：Accepted
> **日期**：2026-11-04
> **关联决策**：ADR-033（LLM 资源 DB 化）、ADR-006（批次轮次计数）、ADR-016（user_id 来自 auth）

---

## 背景与问题

- Provider 层已通过 genai 的 `capture_usage` 捕获每次 LLM 调用的 token 用量
  （`prompt_tokens` / `completion_tokens`），但仅用于本轮成本计算（`cost_usd`）与日志，
  **不落库**：运行结束后无法回答「某用户/租户累计消耗了多少输入输出 token」。
- 计费诉求：把 usage 元数据利用起来，按「每次 LLM 调用一行」记录输入/输出 token 数，
  并关联到发起用户（租户内记账），供后续按用户 / 会话 / 模型聚合出账。

## 决策

1. 新增 `llm_usage_records` 表（`entity_base_with_tenant!` 四固定字段 + 业务字段）：
   - `tenant_id` / `user_id`（记账主体，沿 conversation 记录解析，与 ADR-016 一致）
   - `conversation_id` / `batch` / `turn`（定位到会话内具体一轮推理）
   - `model_name`（模型名，取自 provider 实际请求的模型标识）
   - `input_tokens` / `output_tokens`（LLM 返回的 usage 元数据）
   - `cost_usd`（沿用既有价格表计算的成本，可能为 0.0 = 模型不在价格表）
2. **每次推理（一个 turn 一次 LLM 调用）写一行**，记录点在 LoopEngine 的推理后安全点：
   ProviderResponse 携带 usage 元数据（`prompt_tokens` / `completion_tokens` / `model`），
   LoopEngine 在消费响应时调用 store 的 `save_usage` 落库；记录失败仅 warn 不阻断推理闭环。
3. 取消 / 失败路径不产生 usage 行：无 `StreamEnd` 无 usage 捕获，伪造 0 值行会污染聚合。
4. 查询侧新增登录用户自己的 usage 只读接口（分页明细 + 汇总），按 `tenant_id + user_id`
   作用域过滤（对齐 ADR-059），不开放跨用户查询。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 每次调用一行 usage 记录表 | 粒度完整，可按用户/会话/模型/时间任意聚合 | 行数随调用量增长 | 采纳 |
| 仅在 run_snapshot / conversation 上累加总量 | 零新表 | 无法按模型/时间拆分，覆盖失败即丢数 | 放弃 |
| 从消息表反推 token | 无新写入 | 消息文本无法还原 provider usage，估算失真 | 放弃 |

## 理由

1. 明细行是计费的最小充分事实：总量、模型拆分、时间窗都能由明细聚合得出，反之不行。
2. 记录点选 LoopEngine（provider 产出响应处）而非 gateway：会话内多轮工具循环只有
   LoopEngine 知道每轮的 usage，且此处已有 tenant/user/conversation/batch/turn 上下文。
3. 复用既有 `cost_usd` 价格表计算，成本与 token 同源，不引入第二份价格事实。
4. 记录失败不阻断推理：计费是旁路观测，不能让账本故障打断用户对话（与 checkpoint
   失败语义区分——checkpoint 是状态一致性，必须失败收口）。

## 正面后果

- 可按用户 / 租户 / 会话 / 模型 / 时间维度出账；明细可审计。
- usage 与成本同源落库，价格表更新后历史成本仍可由 token 重新计算。

## 负面后果与缓解

- 每轮推理多一次 insert，写放大有限（一行/轮）；走既有 `operator::insert`，无额外事务开销。
- 上下文压缩（compaction）触发的 LLM 摘要调用暂不计入 usage 行（无 turn 坐标，属内部调用），
  作为已知限制记录，后续需要时再补。
- 记录失败仅丢一行计费数据（warn 可观测），不做重试队列——保持旁路简单。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-11-04 | 初次建档 |
