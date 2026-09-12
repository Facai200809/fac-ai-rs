# ADR-049：运行态会话订阅时补发消息（单 turn 事件流原样重放）

> **状态**：Accepted
> **日期**：2026-09-12
> **取代**：`Supersedes: 018-stop-messages-snapshot`
> **被取代**：无
> **关联决策**：ADR-007（AG-UI wire 格式与 redis 通道）、ADR-012（AG-UI 协议合规）、ADR-014（Gateway SSE 桥接）、ADR-015（雪花 ID string 序列化）、ADR-018（停止发送 MESSAGES_SNAPSHOT，被本决策取代）、ADR-026（发送与订阅拆分）、ADR-030（reasoning 内嵌持久化）、ADR-048（用户消息即时落盘）

---

## 背景与问题

- 前端**刷新页面、或点开一个正在运行/曾经运行的会话**时，会重新订阅既有 `GET /chat/stream` SSE 端点。从前端角度，这次订阅在语义上就是一次"重连"——它期望接续之前的状态，但当前 SSE 只转发订阅时刻之后的**新事件**。
- 现状缺口：ADR-026 确立"发送/订阅拆分，订阅可重入，但**断连窗口内已发生的事件不补发**"。对**已完成**会话，DB 落盘 + REST 拉历史足以接续；但对**正在 running** 的会话，DB 尚无完整落盘，前端也无其他来源补全"截至当前"的状态，导致刷新/重开后**断档、无法接续**。
- 历史背景：ADR-018 曾因旧实现数据质量差（仅拼 Text、丢 ToolUse/Reasoning/ToolResult）而**停止发送 MESSAGES_SNAPSHOT**，但**协议位保留**，并明确预留"未来做断线重连恢复时在保证数据质量前提下重新启用发送"。
- **通道/内存约束（演进定稿）**：
  - Redis 实时桥接现为 **pub/sub（即发即弃）**，**事后读不到**已产生的事件——要做"订阅时补发"必须把事件落成**可读存储**。
  - 为节省内存与传输压力，范围应收窄为**当前进行中的单个 turn**，不做整 batch 缓存。
  - **实时打字机效果要求透传原始增量 delta**，因此事件流必须留存**原始事件**，无法在此之上做"聚合省内存"——最终放弃聚合，补发**原样重放**（方案本就单 turn、体量小，聚合收益甚微）。

## 决策

**为运行态会话补发消息：前端对既有 `GET /chat/stream` 的再次订阅（语义=重连），仅当该会话正在运行时，将 Redis 中**当前单 turn 原始事件流按序原样重放**（顶部补一条 `RUN_START`，runId 与实时流一致），前端按 AG-UI reducer 顺序处理后，再续收实时增量。**不新增端点、不引入独立重连/回放机制、不做任何聚合（不发 `MESSAGES_SNAPSHOT`）。

细化为：

1. **补发范围仅限运行态**：`running` 会话订阅时补发；`finished` / `error` / `waiting`（挂起）/ 暂停等非运行态会话，订阅建立后由前端走 REST 拉历史（DB 已落盘），SSE **不补发**。
2. **补发入口 = 既有 SSE 端点订阅建立时**：不做独立 snapshot 端点，也不做 Last-Event-ID / 事件流回放机制。
3. **数据源 = Redis 单 turn 原始事件流**：只保留**当前进行中的单个 turn**已产生的 AG-UI 原始事件（Text / ToolCall / Reasoning / ToolResult 等，不聚合）。生命周期绑定 turn：
   - **turn start**：agent（持久化模式侧）创建该会话的当前 turn stream；
   - 首个事件即写入 `RUN_STARTED`（携带 agent 分配的 runId），使补发段自洽为一个 run；
   - **turn end**：先走已有 checkpoint 落库（`persist_step` 边界），落库**之后**删除该 turn stream；
   - 会话停止（completed / error / 暂停 / 中断）时同样清理。
4. **通道形态 = 统一 Redis Stream 两用**（替换 pub/sub）：事件全部 XADD 进 turn stream；对每个订阅连接，XREAD（阻塞）自其游标之后读取透传（实时），新连接先自流起点读到当前（补发）。**实时与补发同源**，共享 entry ID 单调游标，无需双通道对账。此点修订 ADR-014 决策 4 与 ADR-026 的"redis 通道零改动"约定。
   - **多 gateway 实例支持（辅助约束）**：实时沿用**独立 XREAD**（不带 consumer group），语义与 pub/sub 的订阅等价——每个 gateway 实例的每个 SSE 连接各自读到**全量**事件，用户连哪台实例都能收到完整实时；补发读同一 stream 同样全量。**严禁对该流启用 consumer group（XREADGROUP）**——那会把事件在各 consumer 间瓜分，破坏多实例下的完整接收。若未来需要"每事件恰好处理一次"的消费（如落盘/指标），须另建独立 group/通道，不复用本条广播流（当前落盘走 worker/job，不经此流）。
5. **补发形态 = 只补未落盘，原样重放**：订阅建立后：
   - 若会话**非运行态** → 不补发任何内容，前端走 REST 拉已落盘历史。
   - 若会话**运行态** → **必定补发一条 `RUN_STARTED`**（runId 与实时一致）——AG-UI 的 `RUN_STARTED` 是必发边界事件，缺失会让前端 reducer 在收到后续 `TEXT_MESSAGE_CONTENT` 等实时增量时报"run not active"：
     - 若未落盘 turn stream **存在** → 补发 `RUN_STARTED` + 该 turn 已产生 delta **原样重放**，随后切实时增量；
     - 若未落盘 turn stream **不存在** → 仍补发 `RUN_STARTED`（runId 取当前 run 元数据），**不重放**任何 delta（尚无未落盘内容），随后切实时。
   - **已落盘的历史消息不补发，由前端走 REST 拉取；不发 `MESSAGES_SNAPSHOT`**——其为全量消息快照语义，不适配"只补未落盘增量"放大（见 018 停发史）。
   - **暗号与 runId 供给**：
     - 未落盘区间暗号 = agent 与 gateway 共用的单 turn stream key（agent 于 turn start 创建、turn end `persist_step` 落库后删除；事件自带 `turn` 坐标与 `sequence` 供过滤）。gateway 以该 key 存在性识别"是否还有未落盘 delta 可补发"，存在与否只影响"是否重放"，不影响"是否必发 RUN_STARTED"。
     - runId 供给 = agent 维护一份**当前 run 元数据**（含 run_id、turn）于 Redis：StreamStart 分配 runId 时写入、RunFinished / 会话停止时清理。gateway 判定运行态后先读它取得与实时一致的 runId 构造必发的 `RUN_STARTED`；该 turn stream 首条事件亦为带同一 runId 的 `RUN_STARTED`，两处对齐。
6. **衔接 = 单调游标**：以订阅时刻 stream 位置为界——之前为补发段，之后为实时段；前端按统一 reducer 顺序处理两段，不重、不漏。entry ID 即天然 cursor，无需额外序号字段。
7. **缓存清理**：按 turn 生命周期及会话停止即删（先落库、再清流），并加短 TTL（如 10 分钟）兜底异常未删；DB 持久化兜底；同一会话任一时刻至多持有一份当前 turn 的事件流，防无限增长。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A. 沿用现状（仅 REST 拉历史兜底） | 无新增机制 | running 会话无可接续来源，刷新/重开即断档 | 放弃 |
| B. 整 batch 聚合缓存发 MESSAGES_SNAPSHOT | 快照完整 | 内存/序列化/传输压力随 batch 增长；打字机需原始、与聚合留存冲突 | 放弃（收敛 C） |
| C.（采纳）单 turn 事件流 + 订阅原样重放 | 内存小、生命周期清晰、实时/补发同源无缝；不聚合复杂度低 | 补发只覆盖当前 turn，更早历史走 REST 合并 | **采纳** |
| D. 独立 `/snapshot` 端点 / 独立重连回放（Last-Event-ID） | 职责独立 | 新增端点与机制，违背"复用现有订阅即重连"约束 | 放弃 |
| E. 每个 run 开局固定发快照（AG-UI 官方范式） | 协议惯例统一 | 每次运行多一次全量序列化，且非"订阅时补发"语义 | 放弃 |

## 理由

1. **复用现有订阅端点 = 语义天然重连**：前端点开会话重建 SSE 本就是"对既有 stream 端点的再次订阅"，补发挂在此订阅建立时机，零新端点零新机制，符合 ADR-026 确立的"前端全权负责流式连接/重建"边界。
2. **running 是唯一需要补发的场景**：running 尚未完全落盘、有实时连续性刚需；非 running 已落盘，REST 拉历史足够，补发纯属浪费且有扰。
3. **单 turn 同时收住内存与传输**：只保留进行中单 turn 未落库的增量，与现有 checkpoint（每 step/finish 落库）天然对齐，"先落库再清流"不丢数据；turn 生命周期自限增长。
4. **统一 Redis Stream 让补发/实时无缝**：单一有序通道共享 entry-ID 游标，新连接补读到当前、在线连接自游标续读，无双通道衔接时的乱序/遗漏；也规避双写的一致性问题。
5. **不聚合、原样重放**：实时打字机本质需要原始 delta，聚合留存与其互斥；且补发数据本就是单 turn、体量小，聚合收益不如把实现降到"原样透传"直白。此点也绕开了 ADR-018 曾因聚合数据质量差而停发的历史死结——无聚合即无聚合错漏。
6. **重复接收由前端 reducer 消解**：重放段与实时段前后相接、游标单调，前端按序应用即可，后端无需处理跨源合并。

## 正面后果

- 修复"刷新 / 点开正在运行会话即断档、无法接续"的核心体验缺口。
- 接入面收敛在既有 SSE 订阅建立处 + Redis 单 turn 事件流维护，无新增端点、无独立回放机制、无聚合逻辑（gateway 零 reducer）。
- 实时与补发同源单通道，前端统一 reducer 语义，无两路对账。
- 单 turn 原样重放使内存最小、实现最直白；turn 生命周期 + TTL 双保险防无限增长。
- 快照在 ADR-018 预留协议位、ADR-026 预留"另行决策"口子上落地，wire 格式（ADR-007/012）保持兼容。

## 负面后果与缓解

- **补发仅覆盖当前进行中 turn**，更早多轮内容需前端与 REST 历史合并。
  - 缓解：更早 turn 已落库（checkpoint），REST 可完整获取；未来可扩展（见"未来优化迭代 TODO"）。
- **Redis 桥接从 pub/sub 改为 Stream**，实时消费链路由 SUBSCRIBE 改 XREAD 阻塞读取。
  - 缓解：这是可补发的共性硬成本；改变集中、可复用，且单 turn 生命周期控制留存规模。
- **每 turn 清理依赖"该 turn 已落库"**，若个别 turn 未走 checkpoint 会丢未落库增量。
  - 缓解：经已确认每 turn 都触发 `persist_step`，清流挂在此边界；兜底"仅已落库才删"+ 短 TTL。
- **掩盖 ADR-026"断连窗口不补发（无回放）"边界**。
  - 缓解：仍**不做**事件流回放 / Last-Event-ID；承接的是"运行态订阅时的状态补发"，落在 ADR-026 预留口内（见 026 修订记录）。
- **运行时新增 Stream 维护是固定 agent-loop 之外的扩展点**。
  - 缓解：维护与组装置于会话链路（结合 ADR-014 桥接），不侵入固定 agent-loop。

---

## 未来优化迭代 TODO（本期不做）

1. **快照扩展到整个 batch / 跨 turn**：当前只补当前进行中 turn，更早需 REST 合并；未来可并落库多 turn 入补发，免前端二次拉取。
2. **补发事件压缩 / 批量编码**：降低大 turn 下注发体积（若单 turn 亦膨胀时启用）。
3. **多 turn 累积重放合并**：把连续已完成 turn 连同当前 turn 一次性重放，减少前端拼装。
4. **Redis 事件流清理水位策略**：主动（turn/会话停止即删）之上的惰性 TTL / 水位兜底。
5. **长连接竞争窗口细化**：补发完成与实时到达交界（XREAD 阻塞窗口）的时序策略。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-12 | 初次建档：运行态会话订阅时补发，取代 ADR-018 停止发送决定 |
| 2026-09-12 | 修订：数据源由"整 batch 聚合缓存"收敛为"单 turn 事件流"（降内存/传输压力）；缓存按 turn 生命周期清理；新增"未来优化迭代 TODO" |
| 2026-09-12 | 定稿：实时链路统一改 Redis Stream（pub/sub→Stream，修订 ADR-014/026 通道约定）；**放弃聚合与 MESSAGES_SNAPSHOT**——单 stream 存原始事件，订阅时前补 RUN_START（runId 由 agent 首条写入）后**原样重放**当前 turn，再切实时；RUN_START、waiting 不补发、TTL 兜底均已锚定 |
| 2026-09-12 | 定稿收敛：补发只针对**未落盘**的当前 turn——已落盘历史由前端 REST 拉取、不补发；确认**不发 MESSAGES_SNAPSHOT**（其全量快照语义与"只补未落盘增量"不符）；未落盘区间的"暗号"= agent/gateway 共用的单 turn stream key 存在性（agent 建/turn end 删）；补充：实时用独立 XREAD（广播）支持多 gateway 实例、禁用 consumer group |
| 2026-09-12 | 修订：运行态订阅**必发 RUN_STARTED**（AG-UI 必发边界事件，缺则前端 reducer 收增量时报 err）——未落盘 stream 存在则连带原样重放，不存在也仅补 RUN_START（不重放）；为此 agent 增加"当前 run 元数据（run_id/turn）"Redis 键作 runId 供给，stream 存在性仅决定是否重放 |