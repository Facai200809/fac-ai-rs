# ADR-025：协作式停止 Run（/chat/stop）

> **状态**：Accepted
> **日期**：2026-08-14
> **取代**：无
> **被取代**：无
> **关联决策**：[ADR-005](./005-cancel-turn-budget-limit.md)（终止条件收敛）、[ADR-012](./012-ag-ui-protocol-compliance.md)（AG-UI 合规）、[ADR-014](./014-gateway-chat-async-dispatch.md)（异步调度解耦）、[ADR-018](./018-stop-messages-snapshot.md)（断线重连缺口预留）、[ADR-026](./026-chat-send-subscribe-split.md)（发送/订阅拆分——pending 窗口动因）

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

1. **信号载体**：Redis key `agent:cancel:{conversation_id}`，带 TTL 兜底（卫生性清理）。完整生命周期：Gateway `POST /chat` 入队时清除（决策 8）→ `POST /chat/stop` 写入 → Worker run 入口原子 DEL 消费（决策 5）→ 每轮循环头检查（决策 2）→ run 收口删除。信号通道与会话状态机**解耦**——checkpoint 不触碰该 key。
2. **两级安全点**：
   - **轮次级**：run 入口（原子 DEL 判定即停，见决策 5）+ 每轮循环头（REASON 前）检查标志；
   - **chunk 级**：LLM 流式消费循环内检查，推理途中即可秒级中断（长推理响应性痛点）。注：流式 chunk 消费循环位于 provider 层（`chat_stream` 内部），chunk 级检查需向 provider 注入取消检查点（如进程内取消令牌，由 worker 观察 Redis 标志后置位，置位须覆盖 run 全周期——含入口之后新到达的 stop）——安全点**层级**属本决策，注入机制归实现计划。
3. **收口语义**（完整复用既有路径，不新增破坏性逻辑）：检测到标志 → 本轮已产生的内容照常按消息格式落盘 → `persist_step(status="stopped")` → 返回 `LoopOutcome::Stopped` → 发布 `RUN_FINISHED { outcome: Success, stopReason: "stopped" }`（AG-UI 官方 outcome 枚举 + 既有 passthrough 扩展字段，对齐 ADR-012）→ job 标记 `completed`（执行器正常收口）→ conversation 状态置 `stopped`（**启用 DB 既有预留值**，不发明新状态）。
4. **stop 端点语义**：幂等。对**存在未收口 job（pending / claimed，含 run 执行中）的会话**写入取消标志——覆盖「job 已入队、run 尚未开始执行」的窗口（ADR-026 后 POST /chat 为纯触发、受理响应即时返回，前端「发送后立刻点停止」必踩该窗口），run 入口原子 DEL 判定即停（见决策 5）；`waiting` 返回成功并提示走 resume 决策取消挂起——**已知限制（2026-08-16 用户决策，保持现状）**：waiting 时 run 已收口、无未收口 run 可停，取消挂起仅将挂起工具以「已取消」错误收尾，run 随后可能继续（≠停止），真正停止需 resume 后 run 运行中再次 stop（两步语义见负面后果）；对**无未收口 job 但 status 卡在 `running` 的会话**（2026-08-20 用户决策）兜底**强置 `stopped`**并返回已受理——worker 崩溃/异常残留导致 run 已不可能再来收口，直接清理 DB 状态解除「永远 running」；已结束/空闲（`completed` / `stopped` / `failed` / `budget_exhausted` / `active`）返回成功无副作用且**不写标志**（避免残留标志误伤后续 run）。归属校验同 `/chat`。
5. **run 入口原子 DEL（判定 + 清除合一）**：命中取消标志 → 立即经收口路径停止（此刻 run 尚未产生任何副作用，收口成本最低，pending/claimed 窗口由此闭合）；未命中 → 正常执行。**防残留误杀**：新 run 入队即清除（POST /chat 先 DEL，见决策 8）——入口 DEL 只可能消费「本次入队之后写入」的合法停止标志，旧 run 残留标志在 run 启动前已被清除，残留误杀**彻底消除**；run 收口删除（正常路径）与 TTL 兜底（worker 崩溃悬挂）降级为卫生性清理。**准入守卫（决策 9 扩展后）**：会话存在未收口 job（pending / claimed，含 run 执行中）拒绝新 job 入队（422）——与 stop 写标志共用「存在未收口 job」判定，双提交闭合，故入口 DEL 判定的对象必为当前 job 对应的 run，该论断在**全部未收口阶段**成立（conversation.status 仅在 run 启动时才置 `running`，running 拦截覆盖不了 pending/claimed 窗口，须靠决策 9 的未收口 job 拦截显式补位）。
6. **`stopped` 为终态**：后续 `/chat` 准入恢复（对齐既有状态机校验，无需新增逻辑）。
7. **SSE 断连不自动触发停止**：SSE 是观察窗口而非生命周期所有者（对齐 ADR-014 解耦设计）。刷新/网络抖动不应误杀任务；前端可在自身断连策略中主动调 `/chat/stop`。断连后事件可见性由 ADR-026 的独立订阅端点（GET /chat/stream）恢复——可随时重新订阅接收**后续**事件，但断连窗口内已发生的事件仍无回放（彻底回放另行决策，ADR-018 预留）。
   - 修订 2026-08-14（ADR-026）：SSE 从 POST /chat 响应体拆至独立 GET 订阅端点，本条结论不变（断连不联动 stop），仅引用的接口形态更新。
8. **入队清除（残留误杀根治，2026-08-16 用户决策）**：Gateway `POST /chat`（run 与 resume 两类 job 统一处理）写入 job 前**先行清除**取消标志（一次 Redis DEL）。由此新 run 永远看不到为旧 run 残留的标志——无论残留来自 stop 与自然完成竞态，还是 worker 崩溃未收口；与「stop 在入队之后写入」的合法停止不冲突（入口 DEL 消费的恰为该标志，stop 语义不受影响）。备选「job 作用域标志」（key 带 job_id、入口 DEL 按 job 匹配）**放弃**：stop 请求需感知具体 job id、消费逻辑按 job 分支，复杂度显著上升；防残留收益已被入队清除完全覆盖——零新增依赖、仅入队路径一次 DEL，收益/成本比最优。
9. **POST /chat 准入扩展（未收口 job 拦截，2026-08-16 用户决策）**：会话存在未收口 job（pending / claimed，含 run 执行中）时拒绝新 job 入队（HTTP 422）。与决策 4 的 stop 写标志**共用「存在未收口 job」判定**——同一查询点、同一语义（一个会话同一时刻至多一个未收口 run）。由此双提交闭合：pending/claimed 窗口内（conversation.status 尚未置 `running`，running 拦截放行）再次 POST /chat 被 422 拒绝，决策 5「入口 DEL 判定对象必为当前 job 对应 run」在全部未收口阶段成立——「后 run 入口 DEL 消费停止标志、前 run 照常继续」的异常路径不存在。联动 ADR-026 决策 1：状态校验由「running 拦截 / waiting+resume 放行」扩展为「running 拦截 + 未收口 job 拦截（422）/ waiting+resume 放行」。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A. 协作式（Redis 标志 + 安全点） | 收口 invariant 全复用、无路由问题、幂等免费、多 worker 扩容无感 | 轮间工具执行期不可中断（最长 tool_timeout_secs） | **采纳** |
| B. 硬掐（AbortHandle + PG 队列路由 + worker 注册表） | 准即时 | 无稳定协程 ID；claim 队列无法定向路由；破坏三条 invariant，需补偿系统 | 放弃 |
| C. DB 状态列作信号（`status=cancelling` + worker 轮询） | 无 Redis 依赖 | 每轮 `persist_step` 写 `running` 会**覆盖回信号**（竞态）；信号与状态机耦合 | 放弃 |
| D. SSE 断连自动停止 | 免用户操作 | 刷新页面即误杀任务；pub/sub 抖动误触发；产品语义激进 | 放弃（策略交前端） |
| E. 准入不扩展（仅 running 拦截） | 零新增校验逻辑 | pending/claimed 窗口双提交放行，同会话可并发两个 run，stop 标志消费对象不确定（决策 5 论断不成立） | 放弃（决策 9 扩展准入） |
| F. waiting 亦写取消标志 | waiting 点停止意图即时落地 | 标志会被 resume 后 run 的入口 DEL 消费而误停；挂起工具关闭须走 resume 决策（checkpoint 唯一写入口）；需排除 resume 入队清除，复杂度上升 | 放弃（保持提示语义，标注已知限制） |

## 理由

1. **工程前提**：tokio 无稳定协程 ID、claim 队列无定向路由能力，方案 B 的两个前提都不成立，非权衡问题而是可行性问题。
2. **invariant 保持**：协作式走正常收口，事务性 checkpoint（唯一写入口）、job 状态、会话状态机、AG-UI 终态事件全部完整——这是本项目最看重的一致性保证。
3. **契约成本最低**：`stopped` 为 DB 契约既有预留值；AG-UI `RunFinished` outcome 官方枚举仅 `success` / `interrupt`（**无 `cancelled`**），停止表达复用既有模式——`outcome: Success` + passthrough 扩展字段 `stopReason: "stopped"`（与 `end_turn` / `interrupt` 同构，`AguiOutcome` 不新增变体）——两侧零私有扩展（满足 ADR-012）。
4. **信号与状态解耦**：Redis key 与 conversation.status 分离，避免方案 C 的覆盖竞态；Redis 已是事件流核心依赖，非新增单点。
5. **响应性达标**：chunk 级安全点覆盖 LLM 推理期（用户感知最长的阶段），轮次级兜底工具与间隙；硬掐唯一的真实优势（即时性）被覆盖到可感知水平。
6. **幂等与竞态封闭**：重复 stop、已结束后 stop、stop 与自然完成竞态（残留标志由入队清除（决策 8）/ 收口删除 / TTL 兜底三重处置）均有确定性语义。
7. **断连不联动**：对齐 ADR-014「gateway 与 worker 解耦」的方向——把激进的产品语义选择（断连即停）留给前端策略层，后端只提供确定性的停止原语。
8. **pending/claimed 窗口必须覆盖**：ADR-026 后 POST /chat 为纯触发、受理响应即时返回，「发送后立刻点停止」必踩该窗口；若不覆盖，窗口内 stop 表现为「受理成功但无副作用、run 照常跑完」，与用户对停止的预期直接冲突，且该窗口正是停止能力最常被触发的场景之一。
9. **入口 DEL 判定即停成本最低**：run 入口处尚未产生任何副作用（无消息落盘、无 checkpoint、无工具执行），此时收口的代价低于任何运行中安全点；且入口与轮次级共用「run 起点」位置，不新增安全点类型。
10. **覆盖窗口不引入路由复杂度**：标志仍按 conversation_id 会话级寻址，worker claim 后由入口 DEL 消费——不要求 stop 定向到具体 worker 实例（延续方案 B 因 claim 队列无法定向路由而放弃的理由）。
11. **入队清除是残留误杀的最廉价根治**：入口 DEL / 收口删除 / TTL 兜底三件套只能把残留暴露窗口「有界化」而无法消除——worker 崩溃或 stop 与自然完成竞态仍可能留标志；入队清除在信号源头切断「旧标志影响新 run」的唯一通路（run 只由 POST /chat 触发，入队必先于入口 DEL），一次 Redis DEL 换取确定性，零新增依赖。备选「job 作用域标志」需 stop 感知 job id 并引入按 job 的消费分支，复杂度换不来入队清除之外的额外收益，故放弃。
12. **waiting 保持提示语义而非写标志**：waiting 时 run 已收口（job 终态、会话挂起等待用户决策），无未收口 run 可停——stop 没有可作用的收口对象，提示是唯一确定语义；「waiting 亦写标志」会使标志被 resume 后 run 的入口 DEL 消费而误停 resume 的 run（除非排除 resume 入队清除，复杂度上升），且挂起工具关闭本就须走 resume 决策（checkpoint 唯一写入口），waiting 写标志收益不明。故保持现状并标注为已知限制（两步语义：resume 决策取消挂起 → run 运行中再次 stop）。
13. **准入扩展是决策 5 论断成立的充要条件**：conversation.status 仅在 run 启动时才置 `running`，running 拦截覆盖不了 pending/claimed 窗口，双提交可放行第二个 job，stop 标志消费对象随之不确定；「存在未收口 job 即拒（422）」与 stop 写标志共用同一判定、零新机制，双提交闭合，决策 5 的确定性论断在全部未收口阶段成立。
14. **`running` 卡死态必须兜底清理**：正常路径下 `status=running` 必伴随未收口 job，run 收口会将其改写为终态；但 worker 崩溃/异常残留时 job 可能已被 stale 恢复机制置终态而 conversation 仍停在 `running`（既有 stale 恢复只重跑 worker 启动、不保证状态归位），此时 stop 无「未收口 run」可停却存在「永远 running」的死锁——前端无法发送新消息。为此 stop 对「无未收口 job 且 status=running」强置 `stopped`（终态），解除卡死。**仅限 `running` 这一卡死态**：`active` 是正常空闲态、`completed`/`stopped`/`failed`/`budget_exhausted` 已是终态，均不越权改写（避免把「本可继续对话的空闲会话」误置终态，也避免重写已终态记录）。

## 正面后果

- 用户获得确定性、幂等的停止能力；失控 run 不再依赖成本上限兜底。
- pending/claimed 窗口内 stop 立即生效，run 不会「照常跑完」；入口即停发生在任何副作用之前，收口与上下文连续性代价最低。
- 残留标志无法波及后续 run：入队清除（决策 8）在源头切断旧标志通路，「stop 后残留误停新 run」的确定性异常路径根除，不再依赖用户重发恢复。
- 停止点数据完整落盘（含 chunk 级部分输出），历史可查、后续 run 上下文连续。
- 多 worker 部署无路由问题，无需 worker 身份体系。
- AG-UI 合规性保持：`RUN_FINISHED` 沿用官方 outcome 枚举（`Success`）+ `stopReason: "stopped"` 扩展字段，前端可区分「用户停止」与「正常完成」，零私有扩展（对齐 ADR-012）。
- 收口路径全复用，新增逻辑集中在安全点检查与收口映射，可测性好（确定性路径）。
- 同会话并发 run 不可能：pending/claimed 窗口内再次 POST /chat 被 422 拒绝（决策 9），stop 标志的消费对象唯一（决策 5 论断成立），「后 run 吞标志、前 run 照常继续」的异常路径不存在。
- waiting 停止语义文档化（已知限制）：stop 对 waiting 会话返回成功 + 明确提示，两步语义（resume 决策取消挂起 → run 运行中再次 stop）如实写入负面后果，前端可据此引导用户，无静默行为。
- **`running` 卡死态可被 stop 解除**：worker 崩溃/异常残留导致的「永远 running」会话（无未收口 job）经 stop 直接强置 `stopped`（终态），前端可据此恢复可交互或引导新建，不再永久锁死。

## 负面后果与缓解

- **工具执行期间不可中断**（最长 `tool_timeout_secs`）：取消在下一安全点生效。
  - 缓解：工具超时既有上限约束最长等待；沙箱脚本超时同理由既有机制兜底。
- **Redis 故障时停止信号不可达**：`/chat/stop` 返回 5xx，用户可重试；run 不受影响继续。
  - 缓解：Redis 本已是 SSE 桥与事件流的核心依赖（ADR-014），非新增单点；标志 TTL 过期自动清理。
- **残留标志误杀（已根治）**：worker 崩溃（标志已写未消费、收口未删除）或 stop 写入与自然完成竞态（gateway 读到 running 后 worker 恰已收口）可能残留标志；若无防护，TTL 窗口内会误停下一次 run。
  - 缓解：**入队清除（决策 8）在源头切断**——新 run 由 POST /chat 触发、入队必先于入口 DEL，任何残留标志在 run 启动前已被清除，误杀路径不存在；收口删除 + TTL 兜底降级为卫生性清理（防 key 无限堆积）。曾评估「job 作用域标志」方案，因复杂度换不来入队清除之外的额外收益而放弃（见决策 8）。
- **waiting 会话 stop 为「提示」而非停止（已知限制）**：waiting 无未收口 run 可停，/chat/stop 仅返回成功并提示走 resume 决策取消挂起——取消挂起仅将挂起工具以「已取消」错误收尾，run 随后继续（≠停止）；真正停止需两步：resume 后 run 运行中再次 stop。
  - 缓解：stop 响应携带明确提示文案，前端据此引导；契约层面如实描述该语义，不伪装成「已停止」。
- **准入扩展引入 422 拒绝**：pending/claimed 窗口内用户连发第二条消息会被拒。
  - 缓解：受理响应含明确错误语义（422 + 「会话存在未收口 job」原因），前端提示「上一条消息仍在处理」；此为确定性语义，非竞态失败。
- **`stopping` 过程无独立可见状态**：conversation 在收口前仍显示 `running`，前端无法区分「跑着」与「正在停」。
  - 缓解：stop 响应返回已受理语义，前端可轮询 conversation 状态；引入 `cancelling` 中间状态列为**非目标**（避免信号通道与状态机耦合，正是方案 C 被否的原因）。
- **卡死态强置 `stopped` 存在误置风险**：若判定时序上「stop 读到无未收口 job + running」的间隙恰好有 worker 正在重启/恢复该 job，强置终态可能打断本应继续的 run。
  - 缓解：误置窗口极窄；`running` 且无未收口 job 本身已是异常态（正常路径两者互斥），强置是确定性兜底；如确有恢复诉求，用户可基于会话快照重建新会话（ADR-018 预留）。该兜底仅作用于 `running` 这一卡死态，不触碰 `active`/终态等正常状态。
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
| 2026-08-16 | 修订（pending/claimed 窗口覆盖，用户决策）：决策 4 撤销「已知限制」——对存在未收口 job（pending/claimed）的会话均写入取消标志，已结束不写（防残留误伤）；决策 2/5 明确 run 入口原子 DEL（判定+清除合一）即停、收口删除标志 + TTL 兜底防残留；新增理由 8-10 与正面/负面后果条目；残留误杀加固方案（新 run 入队清除 / job 作用域标志）待决；todos 跟踪同步 |
| 2026-08-16 | 修订（残留误杀根治，用户决策）：新增决策 8「入队清除」——POST /chat（run/resume 统一处理）入队先行清除取消标志，残留误杀彻底消除，TTL 兜底降级为卫生性清理；放弃「job 作用域标志」；决策 1/5、理由 11、正面/负面后果同步更新；审查发现两项待决策（waiting 状态 stop 语义、pending/claimed 窗口准入守卫），已标注于决策 4/5 注 |
| 2026-08-16 | 修订（waiting stop 语义，用户决策）：决策 4 移除待决标注——保持「返回成功 + 提示」语义并标注为已知限制：waiting 无未收口 run 可停、取消挂起仅关闭挂起工具（≠停止）、真正停止需 resume 后 run 运行中再次 stop；两步语义写入负面后果；放弃「waiting 亦写标志」（会被 resume 后 run 入口 DEL 消费而误停、挂起工具关闭须走 resume 决策）；理由 12、备选方案表 F 行同步 |
| 2026-08-16 | 修订（POST /chat 准入扩展，用户决策）：新增决策 9——会话存在未收口 job（pending/claimed）拒绝新 job 入队（422），与 stop 写标志共用「存在未收口 job」判定，双提交闭合、决策 5「入口 DEL 判定对象必为当前 job 对应 run」在全部未收口阶段成立；决策 5 注更新；联动修订 ADR-026 决策 1（状态校验扩展为 running 拦截 + 未收口 job 拦截）；理由 13、正面/负面后果、备选方案表 E 行同步 |
| 2026-08-20 | 修订（running 卡死态兜底，用户决策）：决策 4 新增第四分支——对「无未收口 job 且 status=running」的卡死会话强置 `stopped` 返回已受理，解除「永远 running」；仅限 `running` 这一卡死态，`active`/终态仍返回 noop 不写；新增理由 14、正面/负面后果条目；联动更新 spec/database-contract 取值说明与 /chat/stop 端点语义 |
