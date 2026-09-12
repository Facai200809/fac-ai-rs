# ADR-014：Gateway Chat 异步调度架构

> **状态**：Accepted
> **日期**：2026-08-09
> **取代**：无
> **被取代**：无
> **关联决策**：ADR-007（流式输出切换 AG-UI wire 格式——本决策在其基础上增加 gateway 入口与调度层）、ADR-012（AG-UI 协议合规强制要求——gateway chat 端点请求体遵循 RunAgentInput）

---

## 背景与问题

- ADR-007 完成了 agent 侧的 AG-UI wire 格式改造（redis 通道载荷 = AG-UI 事件 JSON），但 gateway 侧缺少 HTTP 端点供前端消费。
- agent 的 LoopEngine 当前仅在 CLI / REPL 进程内同步执行——gateway 进程不持有 agent 运行时。
- 如果 gateway 直接在进程内执行 LoopEngine，会把 LLM 连接 / 工具执行等重负载耦合到 HTTP 进程中，导致：
  - 请求级资源竞争（LLM 长连接占用 HTTP 线程池）
  - 无法水平扩展 agent 执行能力（gateway 实例数 = agent 并发上限）
  - 进程崩溃丢失所有进行中的 agent run
- 需要决策：gateway 如何与 agent 运行时解耦，同时提供 AG-UI 协议兼容的 SSE 事件流响应。

## 决策

采用 **PG 队列 + 独立 Worker 消费 + Redis SSE 桥接** 的异步调度架构：

1. **Gateway 只做两件事**：
   - **生产**：POST `/chat` 接收 AG-UI `RunAgentInput`，将任务写入 `agent_run_jobs` PG 队列表（`status = pending`）
   - **桥接**：返回阻塞式 SSE 流，订阅 Redis `agent:stream:{conversation_id}` channel，将 AG-UI 事件原样透传为 SSE data 行

2. **Worker 消费（未来实现）**：
   - 独立进程轮询 `agent_run_jobs` 表，claim pending job → 执行 LoopEngine → 通过 Redis pub/sub 发布 AG-UI 事件 → 标记 job completed/failed

3. **请求体兼容**：POST `/chat` 接收完整 AG-UI `RunAgentInput`（threadId / messages / resume / tools / state / context / forwardedProps），但 gateway 仅消费 `threadId`（→ conversation_id）、`messages` 末条 user 消息（→ input_text）、`resume`（→ job_type 判定），其余字段存储到 `job.extra` 供 worker 按需消费。

4. **SSE 生命周期**：一个 POST 请求 = 一次 SSE 流，收到 `RUN_FINISHED` / `RUN_ERROR` 后自动关闭；120s 无事件（worker 未启动 / 崩溃）发送 `RUN_ERROR` 兜底关闭。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A：PG 队列 + 独立 Worker + Redis SSE 桥接 | gateway 轻量（无 agent 依赖）；agent 可水平扩展（多 worker 实例）；进程崩溃不丢失 job（PG 持久化）；已有 PG + Redis 基础设施零新依赖 | 增加 PG 队列表；worker 未实现时 SSE 无事件（idle 超时兜底） | **采纳** |
| B：Gateway 进程内执行 LoopEngine | 最简单，无 IPC；延迟最低（无队列出队） | gateway 承载 LLM/工具重负载；不可水平扩展 agent；进程崩溃丢 run；gateway 与 agent 强耦合（ARCHITECTURE.md 禁止） | 放弃 |
| C：Redis / RabbitMQ 消息队列 | 成熟 MQ 能力（ack/retry/dead-letter） | 引入新中间件依赖（当前仅 PG + Redis）；Redis Stream 可做但语义不如 PG 表灵活查询；运维复杂度增加 | 放弃 |

## 理由

1. **PG 队列足够简单且零新依赖**：项目已有 PostgreSQL + Redis，PG 表 + 轮询对于当前 agent job 吞吐量（非高频、可秒级延迟）完全够用。引入 RabbitMQ / Kafka 属过度设计。

2. **架构解耦是 ARCHITECTURE.md 的硬约束**：§3.2 第 5 条明确「应用层模块之间不得直接 import 业务实现」。gateway 进程内执行 LoopEngine 会引入 `gateway → agent` 依赖，违反分层规则。异步队列天然解耦。

3. **PG 持久化保证 job 不丢**：对比 Redis Stream（内存优先、AOF 可配），PG 的 ACID 保证更可靠。agent run 是长任务（可能数分钟），崩溃恢复是刚需。

4. **Redis SSE 桥接复用已有通道**：ADR-007 已建立 `agent:stream:{conversation_id}` redis pub/sub 通道和 AG-UI 事件 JSON 载荷格式。gateway 只需订阅 + 转发，零额外编码。

5. **AG-UI RunAgentInput 兼容是前置条件**：ADR-012 强制 chat 相关接口遵循 AG-UI 标准。接收完整 RunAgentInput 并映射到内部模型，既满足协议兼容又保留未来扩展能力（tools / state / context 等字段存储但不消费）。

## 正面后果

- gateway 与 agent 完全解耦，各自独立部署 / 扩缩容。
- agent 执行能力可通过增加 worker 实例水平扩展。
- job 持久化在 PG 中，worker 崩溃后可恢复执行。
- SSE 桥接层轻量（纯 redis 订阅 + 透传），不消耗 gateway 计算资源。
- 前端可直接对接 AG-UI 官方 SDK / CopilotKit 组件生态（POST + SSE）。

## 负面后果与缓解

- **Worker 未实现时 SSE 无事件**：当前只有 gateway 侧（生产 + 桥接），worker 消费侧尚未实现。SSE idle 超时（120s）兜底发送 RUN_ERROR 关闭流，前端可感知。
  缓解：idle 超时 + 前端重试策略；worker 作为下一步优先实现。

- **PG 轮询的延迟与开销**：worker 需轮询 `agent_run_jobs` 表，空轮询浪费 DB 连接。
  缓解：轮询间隔可配（建议 1-3s）；未来可引入 Redis LIST 做 job notify（BLPOP 唤醒 worker）。

- **PG 队列表增长**：已完成 / 失败的 job 记录累积。
  缓解：定期清理（cron 或 worker 自带的 GC）；`deleted_at` 软删已有。

- **SSE 连接占用**：每个 chat 请求持有一条 redis pub/sub 专用连接直到 run 结束。
  缓解：长 run 场景需关注 redis 连接数上限；可引入连接池复用或 LISTEN/NOTIFY 替代。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-09 | 初次建档：Gateway Chat 异步调度架构（PG 队列 + Worker 消费 + Redis SSE 桥接） |
| 2026-09-12 | 修订（ADR-049 联动）：Redis SSE 桥接由 pub/sub 改为统一 Redis Stream（单 turn 事件流）两用——实时透传 + 运行态订阅时补发原样重放；SSE 消费链路由 SUBSCRIBE 改 XREAD 阻塞读取，替换决策 4 的"pub/sub 零额外编码"表述；通道约定详见 ADR-049 |
