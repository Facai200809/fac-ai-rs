# ADR-051：turn 事件流改为短 TTL 自然过期，根治实时收尾事件被吞

> **状态**：Accepted
> **日期**：2026-09-13
> **取代**：（无）
> **被取代**：无
> **关联决策**：ADR-007（AG-UI wire 与 redis 通道）、ADR-014（Gateway SSE 桥接）、ADR-026（发送/订阅拆分）、ADR-049（运行态订阅补发——本决策修订其 turn 清理策略）

---

## 背景与问题

- 生产实测（`conversation_id=7504465786858246147` 等多会话）出现 **SSE 实时链路偶发吞 `tool-call-result` / `tool-call-end`** 事件：前端工具调用长期停留在 loading，无收尾。
- 已确认**落库数据完整**（DB 中 tool_use / tool_result 全量配对、ID 一致），缺失仅发生在**实时交付链**、且集中于 turn 末尾的收尾事件。
- 根因链：
  1. agent 每 turn 走到 `persist_step`（StepEnd checkpoint）落库后，立即调用 [`clear_current_turn()`](file:///Users/rich/Workspace/Rust/fac-ai-rs/src/agent/provider/stream_sink.rs#L513-L516) → `turn_stream::del()` 把整个单 turn 事件流 `DEL` 掉（ADR-049 决策 3：「先落库、再清流」）。
  2. gateway 实时消费用**非阻塞 XREAD 轮询**（[sse.rs#L154-L157](file:///Users/rich/Workspace/Rust/fac-ai-rs/src/gateway/service/sse.rs#L154-L157)）：`Ok(entries) if entries.is_empty() => sleep`。Redis 对**已被 DEL 的 key** 的 XREAD 返回的就是**空数组**，gateway 无法区分「无新事件」与「流已被删」。
  3. 于是 turn 末尾、尚未被 gateway 读到的 `tool-call-end` / `tool-call-result`（在 agent 收尾序列里位置最靠后、与落库窗口竞争最激烈），随流的物理删除一起消失，且 gateway 无感知、不补发、不报错 → 前端永久缺这两个事件。
- 起因为 ADR-049 将实时链路从 pub/sub（SUBSCRIBE 长连接推送，事件来即推、无"删流"概念）改为 Stream（落库即 DEL + 非阻塞 XREAD 轮询）后引入的竞态窗口——与"消息通讯大改后才出现"的时间线吻合。

## 决策

**将 turn 事件流从「turn end 落库后立即 DEL」改为「turn end 落库后置 60s 短 TTL 让流自然过期」**：给 gateway 留出充足的读窗口读走 turn 末尾收尾事件，从根源消除"DEL 抢占读流"的竞态。

细化为：

1. **turn end 落库后不再立即 `DEL`**，改为对该 turn 事件流执行 `EXPIRE 60s`（`turn_stream::touch_ttl()` 现已有该能力基座，见 [turn_stream.rs#L300-L315](file:///Users/rich/Workspace/Rust/fac-ai-rs/src/shared/redis/turn_stream.rs#L300-L315)）。
2. **60s 到期由 Redis 自动回收**该流；期间的 gateway XREAD 读到收尾事件后按既有 `is_terminal` / 游标续读逻辑处理，不再因 DEL 而丢。
3. **新 turn 首事件 XADD 时隐含重建**：新 turn 开始、首个 XADD 命中同名 key 时，Redis `XADD` 自动在建流；若旧流仍在 60s 保留期内，则存在**跨 turn 混流**问题——须在同 turn 生命周期内通过 event 自带 `turn` 坐标过滤，且 gateway 补发判定遵循 ADR-049（补发只针对未落盘区间）。**此混流窗口存在但可接受**（60s 内下一个 turn 的概率低、且事件带 turn 坐标；详见负面后果与缓解）。
4. **补发暗号语义微调（修订 ADR-049 决策 3/5「存在性=未落盘暗号」）**：turn stream key 的存在性不再等同于「存在未落盘 delta」——60s 保留期内即使该 turn 已落库，流仍存在。因此 gateway **补发重放判定**从「key 存在即重放」收敛为「key 存在 **且** 流内不存在该 turn 已封口标记」或直接以「流内未出现 RUN_FINISHED/RUN_ERROR 等终态且属当前未落盘 turn」为准（实现择一，见计划）。**非运行态会话仍不补发，行为不变**。
5. **兜底防无限增长**：60s TTL 既是本方案的核心（窗口），也是异常场景的兜底（异常未及时续时 60s 后自动回收），替代原 600s 兜底 TTL 的主动回收主路径；run_meta 维持原 600s 兜底不变。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A.（采纳）turn 落库后置 60s TTL 自然过期 | 改动微、契合"DB 为准+实时仅增强"架构；gateway 有充足读窗；消除 DEL 抢占 | 60s 保留期内存在性与"未落盘"语义短暂偏差（新 turn 混流/补发判定需微调） | **采纳** |
| B. 收尾事件封口写 | 语义精确，gateway 读封口才认定读完 | 跨主循环侵入大，改动广播到 loop_engine 各收口分支，回归面广 | 放弃 |
| C. gateway 感知删除 + REST 兜底拉齐 | 根治盲区、无混流 | 跨端联动复杂，需在 gateway 判定"流被删"并转拉 REST，影响补发语义与多实例一致性 | 放弃 |
| D. 维持立即 DEL + 依赖前端刷新拉 REST | 现状，零改动 | 实时用户体验缺口不修复，loading 卡持久活 | 放弃 |

## 理由

1. **直击根因**：吞事件源于「DEL 抢在读流之前」的竞态；改 TTL 自然过期直接消除该抢占点，gateway 负起"读完收尾再让流消失"的责任，而非依赖时序巧合。
2. **最小侵入**：改动收敛在 turn 清理路径（`clear_current_turn` → 置 TTL）+ turn_stream 原语（复用 `touch_ttl`），不触 loop_engine 各收口分支、不动 gateway 读写主流程、不回归已定稿的 AG-UI wire（ADR-007/012）。
3. **与既有架构一致**：正确性仍由 DB 落盘 + REST 兜底保证，实时流仅体验增强（ADR-026/049 话语）；TTL 过期是"基态石墨"，不新增独立机制。
4. **兜底与主路径合一**：60s TTL 既提供读窗（主目的）又防无限增长（兜底），替代 600s 兜底成为主动回收主路径，语义更单纯。
5. **保留"单 turn 暗号"多数场景语义**：未落盘区间暗号在绝大多数运行态（turn 进行中、流未被删）仍成立；仅 60s 收尾窗口出现偏差，用事件自带 turn 坐标 + 补发判定微调规避。

## 正面后果

- 消除 turn 末尾 `tool-call-result` / `tool-call-end` 被吞的竞态根因，实时收尾事件可靠送达。
- 改动局部、回归面小，不触碰 DB checkpoint 唯一入口红线（Redis 写不属 DB 写）。
- gateway 读取逻辑保持"读空即 sleep"不变（仍无法区分空/删无妨，因不再主动删），无跨端联动。
- 60s 窗口足够覆盖 gateway 轮询（`REALTIME_POLL_INTERVAL` 毫秒级）与大多数连接保活，收尾事件可有充足读窗。

## 负面后果与缓解

- **60s 保留期内「key 存在」与「已落盘」语义短暂并存**，可能使运行态订阅补发读到此 turn 已出现过了终态事件但其流尚未过期。
  - 缓解：补发重放判定从"key 存在即重放"收敛为"key 存在且流内未含该 turn 终态（或未封口）";已含终态则由终态作为边界，前端 reducer 可判定 turn 已完成、改走 REST 拉历史。
- **新 turn 在旧 turn 60s 保留期内开始 → 同 key 混流**。
  - 缓解：XADD MAXLEN 约束下事件自带 `turn` 坐标（ADR-049 已要求事件携带 turn/sequence），gateway/前端按 turn 过滤即可；且 60s 内开启下一 turn 概率低，属可接受权衡。
- **吞事件根本消除不完全依赖 TTL 时长的精确值**。
  - 缓解：60s 远大于轮询间隔与收尾事件产生到删除的典型窗口；若极端落后连接仍读不完，由 REST 历史兜底（前端刷新即回血），不造成数据丢失。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-13 | 初次建档：turn 事件流由"turn 落库后立即 DEL"改为"置 60s TTL 自然过期"，修复实时链路吞 tool-call-result / tool-call-end；修订 ADR-049 turn 清理策略与补发暗号语义 |