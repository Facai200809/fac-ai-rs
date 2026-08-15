# ADR-025：协作式停止 Run（/chat/stop）

> **状态**：Accepted
> **日期**：2026-08-14
> **取代**：无
> **被取代**：无
> **关联决策**：[ADR-005](./005-cancel-turn-budget-limit.md)（终止条件收敛）、[ADR-012](./012-ag-ui-protocol-compliance.md)（AG-UI 合规）、[ADR-014](./014-gateway-chat-async-dispatch.md)（异步调度解耦）、[ADR-018](./018-stop-messages-snapshot.md)（断线重连缺口预留）

---

## 背景与问题

- **用户没有任何停止手段**：ADR-005 取消轮次预算后，终止条件收敛为 EndTurn / 挂起 / 错误 / 成本上限。长推理模型或失控循环只能烧完 `max_cost_usd`（默认 5 美元）才停，用户无法主动干预。
- **SSE 断连无感知**：事件链路（worker → Redis pub/sub → gateway SSE）是单向 fire-and-forget，前端断连/刷新后 run 照常跑完，窗口期事件永久丢失（pub/sub 无持久化）。
- **用户初步提议被否**：「worker 记线程/协程 ID，`/chat/stop` 经 PG 队列通知 worker 按 ID 硬掐」。经论证存在三重工程障碍：
  1. tokio 多线程调度下 task 不绑定线程，**无稳定协程 ID**，标识前提不成立；
  2. `agent_run_jobs` 是 claim 抢占模式（`FOR UPDATE SKIP LOCKED`），stop 消息会被**任意 worker** 抢走，无法定向路由到持有 task 的实例，需引入 worker 身份体系；
  3. `abort()` 在任意 await 点 drop future，破坏既有三条收口 invariant（事务性 checkpoint、job 状态收口、会话状态机），善后补偿复杂度远超收益。

## 决策

采用**协作式停止（cooperative cancellation）**：取消信号 + 循环安全点检查 + 正常收口路径，不做硬掐。

1. **信号载体**：Redis key `agent:cancel:{conversation_id}`，带 TTL 兜底。Gateway `POST /chat/stop` 写入，Worker 消费。信号通道与会话状态机**解耦**——checkpoint 不触碰该 key。
2. **两级安全点**：
   - **轮次级**：run 入口 + 每轮循环头（REASON 前）检查标志；
   - **chunk 级**：LLM 流式消费循环内检查，推理途中即可秒级中断（长推理响应性痛点）。注：流式 chunk 消费循环位于 provider 层（`chat_stream` 内部），chunk 级检查需向 provider 注入取消检查点（如进程内取消令牌，由 worker 消费 Redis 标志后置位）——安全点**层级**属本决策，注入机制归实现计划。
3. **收口语义**（完整复用既有路径，不新增破坏性逻辑）：检测到标志 → 本轮已产生的内容照常按消息格式落盘 → `persist_step(status="stopped")` → 返回 `LoopOutcome::Stopped` → 发布 `RUN_FINISHED { outcome: Success, stopReason: "stopped" }`（AG-UI 官方 outcome 枚举 + 既有 passthrough 扩展字段，对齐 ADR-012）→ job 标记 `completed`（执行器正常收口）→ conversation 状态置 `stopped`（**启用 DB 既有预留值**，不发明新状态）。
4. **stop 端点语义**：幂等。仅对 `running` 生效；`waiting` 返回成功并提示走 resume 决策取消挂起（注：取消挂起仅将挂起工具以「已取消」错误收尾，run 随后可能继续，并非停止 run）；已结束（`completed` / `stopped` / `failed` / `budget_exhausted`）返回成功无副作用。归属校验同 `/chat`。**已知限制**：job 入队后、worker claim 前（conversation 尚非 `running`）的 stop 为无副作用成功，不拦截待执行 run——是否覆盖该窗口另行决策（见修订记录）。
5. **新 run 启动时清除残留取消标志**（状态机守卫保证此时旧 run 必已收口），防旧标志误杀新 run；TTL 兜底 worker 崩溃未消费的悬挂标志。
6. **`stopped` 为终态**：后续 `/chat` 准入恢复（对齐既有状态机校验，无需新增逻辑）。
7. **SSE 断连不自动触发停止**：SSE 是观察窗口而非生命周期所有者（对齐 ADR-014 解耦设计）。刷新/网络抖动不应误杀任务；前端可在自身断连策略中主动调 `/chat/stop`。断连后事件可见性由 ADR-026 的独立订阅端点（GET /chat/stream）恢复——可随时重新订阅接收**后续**事件，但断连窗口内已发生的事件仍无回放（彻底回放另行决策，ADR-018 预留）。
   - 修订 2026-08-14（ADR-026）：SSE 从 POST /chat 响应体拆至独立 GET 订阅端点，本条结论不变（断连不联动 stop），仅引用的接口形态更新。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A. 协作式（Redis 标志 + 安全点） | 收口 invariant 全复用、无路由问题、幂等免费、多 worker 扩容无感 | 轮间工具执行期不可中断（最长 tool_timeout_secs） | **采纳** |
| B. 硬掐（AbortHandle + PG 队列路由 + worker 注册表） | 准即时 | 无稳定协程 ID；claim 队列无法定向路由；破坏三条 invariant，需补偿系统 | 放弃 |
| C. DB 状态列作信号（`status=cancelling` + worker 轮询） | 无 Redis 依赖 | 每轮 `persist_step` 写 `running` 会**覆盖回信号**（竞态）；信号与状态机耦合 | 放弃 |
| D. SSE 断连自动停止 | 免用户操作 | 刷新页面即误杀任务；pub/sub 抖动误触发；产品语义激进 | 放弃（策略交前端） |

## 理由

1. **工程前提**：tokio 无稳定协程 ID、claim 队列无定向路由能力，方案 B 的两个前提都不成立，非权衡问题而是可行性问题。
2. **invariant 保持**：协作式走正常收口，事务性 checkpoint（唯一写入口）、job 状态、会话状态机、AG-UI 终态事件全部完整——这是本项目最看重的一致性保证。
3. **契约成本最低**：`stopped` 为 DB 契约既有预留值；AG-UI `RunFinished` outcome 官方枚举仅 `success` / `interrupt`（**无 `cancelled`**），停止表达复用既有模式——`outcome: Success` + passthrough 扩展字段 `stopReason: "stopped"`（与 `end_turn` / `interrupt` 同构，`AguiOutcome` 不新增变体）——两侧零私有扩展（满足 ADR-012）。
4. **信号与状态解耦**：Redis key 与 conversation.status 分离，避免方案 C 的覆盖竞态；Redis 已是事件流核心依赖，非新增单点。
5. **响应性达标**：chunk 级安全点覆盖 LLM 推理期（用户感知最长的阶段），轮次级兜底工具与间隙；硬掐唯一的真实优势（即时性）被覆盖到可感知水平。
6. **幂等与竞态封闭**：重复 stop、已结束后 stop、stop 与自然完成竞态（残留标志由新 run 启动清除 + TTL 兜底）均有确定性语义。
7. **断连不联动**：对齐 ADR-014「gateway 与 worker 解耦」的方向——把激进的产品语义选择（断连即停）留给前端策略层，后端只提供确定性的停止原语。

## 正面后果

- 用户获得确定性、幂等的停止能力；失控 run 不再依赖成本上限兜底。
- 停止点数据完整落盘（含 chunk 级部分输出），历史可查、后续 run 上下文连续。
- 多 worker 部署无路由问题，无需 worker 身份体系。
- AG-UI 合规性保持：`RUN_FINISHED` 沿用官方 outcome 枚举（`Success`）+ `stopReason: "stopped"` 扩展字段，前端可区分「用户停止」与「正常完成」，零私有扩展（对齐 ADR-012）。
- 收口路径全复用，新增逻辑集中在安全点检查与收口映射，可测性好（确定性路径）。

## 负面后果与缓解

- **工具执行期间不可中断**（最长 `tool_timeout_secs`）：取消在下一安全点生效。
  - 缓解：工具超时既有上限约束最长等待；沙箱脚本超时同理由既有机制兜底。
- **Redis 故障时停止信号不可达**：`/chat/stop` 返回 5xx，用户可重试；run 不受影响继续。
  - 缓解：Redis 本已是 SSE 桥与事件流的核心依赖（ADR-014），非新增单点；标志 TTL 过期自动清理。
- **`stopping` 过程无独立可见状态**：conversation 在收口前仍显示 `running`，前端无法区分「跑着」与「正在停」。
  - 缓解：stop 响应返回已受理语义，前端可轮询 conversation 状态；引入 `cancelling` 中间状态列为**非目标**（避免信号通道与状态机耦合，正是方案 C 被否的原因）。
- **chunk 级中断的部分输出正确性风险**：半途 break 流式消费需保证部分内容按消息格式完整组装。
  - 缓解：契约层面 MUST（部分输出落盘不产生空消息、不破坏 content 结构），实现计划须含专项测试。
- **断连窗口事件丢失不随本决策解决**：为既有独立缺口。
  - 缓解：ADR-018 已预留快照协议位，断线重连恢复另行决策。
  - 修订 2026-08-14（ADR-026）：发送/订阅拆分后断连可重新订阅，"断连后后续事件永久失明"已消除；但断连窗口内已发生的事件仍无回放（pub/sub 无持久化），彻底解决仍需 ADR-018 预留的回放/快照通道。
- **契约级变更**：conversation 状态机启用 `stopped`、新增 `/chat/stop` 端点、`LoopOutcome` 新增 `Stopped` 变体（agent-contract §1 收口枚举同步）、`RUN_FINISHED.stopReason` 新增 `"stopped"` 取值（outcome 枚举不变），需经 /facai-contract 同步 `spec/`（agent / api / database 三处）。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-14 | 初次建档：协作式停止 run，Redis 标志 + 两级安全点，启用预留状态 `stopped`，SSE 断连不联动 |
| 2026-08-14 | 修订（ADR-026 联动）：决策 7 与断连负面后果的接口形态更新——SSE 拆至 GET /chat/stream，断连可重连订阅；结论不变（断连不联动 stop） |
| 2026-08-16 | 修订（审查合规修正 + 澄清）：AG-UI 官方 outcome 仅 success/interrupt（无 cancelled）——决策 3/理由 3/正面后果改为 `RUN_FINISHED { outcome: Success, stopReason: "stopped" }`，AguiOutcome 不新增 Cancelled 变体（对齐 ADR-012）；决策 2 补注 chunk 级安全点位于 provider 流式消费循环（需注入取消检查点，层级归本决策、机制归计划）；决策 4 澄清 waiting 取消挂起语义（取消挂起 ≠ 停止 run）并标注 pending 窗口 stop 失效为已知限制，是否覆盖该窗口待决策 |
