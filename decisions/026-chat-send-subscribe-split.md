# ADR-026：Chat 发送与订阅拆分（POST /chat + GET /chat/stream）

> **状态**：Accepted
> **日期**：2026-08-14
> **取代**：无（修订 [ADR-014](./014-gateway-chat-async-dispatch.md) 的接口形态部分，核心异步调度架构不变）
> **被取代**：无
> **关联决策**：[ADR-007](./007-ag-ui-wire-format.md)（AG-UI wire 格式沿用）、[ADR-012](./012-ag-ui-protocol-compliance.md)（协议合规）、[ADR-014](./014-gateway-chat-async-dispatch.md)（异步调度架构，本决策变更其 SSE 桥接挂载点）、[ADR-015](./015-snowflake-id-string-serialization.md)（conversation_id 回传 string）、[ADR-025](./025-cooperative-run-stop.md)（停止能力，接口形态联动修订）

---

## 背景与问题

- **POST /chat 响应体与事件传输强耦合**：现行架构（ADR-014）一个 POST 请求 = 一条 SSE 流，触发 run 与接收事件绑定在同一连接上，导致：
  - **断连即永久失明**：SSE 断开后没有任何重新订阅入口——run 继续跑，但前端从此看不到任何后续事件（ADR-025 已确认该缺口）。
  - **订阅必须与发送同时发生**：前端无法"先订阅、后发送"，也无法在切换会话窗口时预挂订阅——每次发消息才建流。
  - **idle 假错误**：120s 无事件注入 `RUN_ERROR`（原为 worker 崩溃兜底）在"订阅先于发送"场景下会误报。
- **会话懒创建的时机约束**：前端「新聊天发消息时」才应创建 conversation（点新建按钮不建，防空会话泛滥）。会话创建承载于既有 `POST /conversation/create`，订阅端点不承担建会话职责（曾考虑 GET 空参隐式建会话，因语义混杂被否，见决策 3）。
- **@ag-ui/client 适配性存疑**：官方 client 假设 POST 直接返回事件流的传输模式，与新接口形态不符；其是否可适配为前端侧问题，后端接口形态不迁就。

## 决策

**事件类型沿用 AG-UI（redis 通道与 wire 格式零改动），将 HTTP 接口拆为发送与订阅两个独立端点：**

1. **POST `/chat`（纯触发）**：请求体与现行完全一致（AG-UI `RunAgentInput`，ADR-012 兼容保留），**不再升级为 SSE**，返回轻量 JSON 受理响应（job 入队确认，含 conversation_id）。状态校验（ADR-025 决策 9 联动扩展）：**running 拦截 + 未收口 job（pending / claimed）拦截（422）**——会话存在未收口 job 即拒绝新入队，waiting+resume 放行不变；原「running 拦截」语义不足以覆盖 pending/claimed 窗口（conversation.status 仅在 run 启动时才置 running），故扩展而非保持「语义不变」（详见 ADR-025 决策 9）。
2. **GET `/chat/stream?conversation_id=xxx`（SSE 订阅）**：JWT 鉴权 + conversation 归属校验（同 POST），桥接 Redis `agent:stream:{conversation_id}` 原样透传 AG-UI 事件（bridge 逻辑复用 ADR-014 实现）。
3. **conversation_id 必填**：不支持下空参隐式建会话。新会话由前端显式调用既有 `POST /conversation/create` 创建（归属用户由 JWT 填充，ADR-016），再凭返回的 conversation_id 建立 GET 订阅。订阅建立后仍立即推送一个 AG-UI `RAW` 事件作为订阅就绪确认（服务于「先订阅后发送」时序，前端收到确认再 POST 发送）。不使用 CUSTOM 事件（ADR-007 Phase 2 已明确不做）与自定义响应头（原生 EventSource 不可读）。
   - 修订 2026-08-14：撤销原「conversation_id 可空 → 隐式新建」设计——订阅端点保持无副作用（幂等可重入，断线任意重订阅），建会话是独立生命周期动作，回归既有 create 端点。
4. **前端调用时机（用户指定）**：切换历史聊天窗口、或新聊天发送消息时建立订阅（**不是**点新建会话时——懒创建，最小化空会话）。新聊天发送消息时序：`POST /conversation/create` 拿 conversation_id → GET 订阅（收到 RAW 就绪确认）→ POST `/chat` 发送，run 事件不漏收。
5. **SSE 流生命周期**：run 终态事件（`RUN_FINISHED` / `RUN_ERROR`）转发完毕后关闭；无 run 期间靠 keep-alive 长挂。**移除 idle 超时假 `RUN_ERROR` 兜底**——订阅与发送解耦后，"worker 未响应"的感知职责移至 POST 受理响应与前端自身超时策略，订阅通道不再承担。
6. **前端适配原则**：`@ag-ui/client` 能适配则适配，不能适配则弃用、前端自封装订阅层；后端接口形态不以该 client 的假设为准。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A. 发送/订阅拆分（POST 触发 + GET 订阅） | 断连可重连订阅（恢复后续可见性）；订阅先于发送；订阅端点无副作用可任意重入；bridge 零改动复用 | 端点从 1 个变 2 个，前端订阅层需自行管理时序 | **采纳** |
| B. 维持 POST-SSE 一体 + 断线回放（Last-Event-ID） | 接口不变 | 需事件持久化 + 回放（Redis pub/sub 做不到，须换 Redis Stream / PG），改造面大且引入新存储语义 | 放弃（回放缺口留 ADR-018 预留） |
| C. WebSocket 双向通道 | 全双工、天然双向 | 事件载荷与 AG-UI SSE 生态脱节；gateway/前端改造面最大 | 放弃 |

## 理由

1. **断连恢复是刚需且本方案最便宜**：pub/sub 无持久化是事实约束，方案 B 需换基础设施才能根治回放；拆分端点用零新增依赖换来"随时重新订阅、后续事件不再失明"，收益/成本比最高。
2. **订阅确认走 RAW 事件**：AG-UI 标准事件（ADR-013 已有用例），任何 SSE 客户端都能收到，规避 CUSTOM 不做（ADR-007）与响应头不可读（原生 EventSource）两条限制，满足 ADR-012 零私有扩展。
3. **职责单一**：会话创建（`/conversation/create`）、订阅（GET `/chat/stream`）、发送（POST `/chat`）三个生命周期动作各自独立端点。隐式建会话会使订阅端点产生副作用——同一 GET 调用因参数差异创建新资源，与「订阅幂等可重入」（断线重订阅）语义冲突；懒创建时机仍由前端控制，仅承载方式回归既有 create 端点。
4. **idle 假错误的移除是语义纠偏**：订阅与发送解耦后，"无事件"是订阅通道的合法常态，注入 RUN_ERROR 是错误信号；感知职责归还 POST 受理与前端策略，各通道职责单一。
5. **改动面收敛在 gateway**：redis 通道、事件 wire 格式、worker 侧零改动（沿用 ADR-007/014），只动 HTTP 层两个 handler。
6. **接口形态不迁就 @ag-ui/client**：该 client 绑定 POST-流假设，适配性收益有限；自封装订阅层（EventSource/fetch-SSE）复杂度可控，且与 RAW 确认事件、run 级关流语义的配合更直接。

## 正面后果

- 断连/刷新/切窗后可随时重新订阅，**后续**事件不再永久失明（ADR-025 的断连可见性缺口大幅缓解）。
- "先订阅后发送"时序成立，run 首事件（RUN_STARTED）不漏收。
- 三端点职责单一（创建 / 订阅 / 发送），订阅端点无副作用、可任意重入；懒创建时机仍由前端控制，空会话从交互源头受控。
- POST 受理响应（JSON）天然可表达受理结果，前端可据此做发送侧超时/重试，不再与事件流混杂。
- gateway 改动面小且 bridge 复用，worker 与 redis 链路零感知。

## 负面后果与缓解

- **断连窗口内已发生的事件仍丢失**：pub/sub 无回放，重连订阅只能收到订阅之后的事件。
  - 缓解：配合刷新时 REST 拉取 DB 消息补齐；彻底回放另行决策（ADR-018 预留 MESSAGES_SNAPSHOT 协议位）。
- **端点翻倍、前端需管理订阅时序**（切窗重订阅、发消息前确保订阅）。
  - 缓解：前端订阅层封装为一次性职责（对齐决策 4 时机）；@ag-ui/client 弃用时自封装成本可控。
- **前端时序链变长**：新聊天发送消息需 create → 订阅 → 发送三步；create 后放弃发送的空会话残余风险仍在（既有风险，非本决策引入）。
  - 缓解：前端订阅层封装为一次性职责（对齐决策 4 时机）；后台可按需清理零消息会话（非本决策范围）。
- **移除 idle 兜底后，worker 全挂时订阅流安静长挂**：前端无从通过订阅通道感知。
  - 缓解：感知职责移至 POST 受理 + 前端发送侧超时；keep-alive 维持连接活性。
- **`docs/external/frontend-integration-guide.md` 等前端对接文档需同步重写**，且为破坏性接口变更（POST 响应形态改变），前后端需协同发版。
  - 缓解：经 /facai-contract 同步 `api-contract`（/chat 端点表、流程描述、字段映射章节整体改写）。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-14 | 初次建档：POST /chat 改纯触发、新增 GET /chat/stream 订阅（RAW 确认事件 + 懒建会话 + run 级关流），事件类型沿用 AG-UI |
| 2026-08-14 | 修订：撤销 GET 空参隐式建会话——conversation_id 必填，新会话走既有 POST /conversation/create；RAW 确认事件保留（语义为订阅就绪确认）；订阅端点无副作用可重入 |
| 2026-08-16 | 修订（ADR-025 决策 9 联动）：决策 1 状态校验扩展——「running 拦截」扩展为「running 拦截 + 未收口 job（pending/claimed）拦截（422）」，waiting+resume 放行不变 |
