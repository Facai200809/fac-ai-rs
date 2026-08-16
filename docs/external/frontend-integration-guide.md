# FacAI 前端适配指南

> **适用范围**：Chat 链路的请求 / 响应数据格式，覆盖 conversation 状态机、ask_user 中断 / 恢复流程、流式事件订阅与拼接。
>
> **生成日期**：2026-08-12；**修订**：2026-08-16（ADR-026 发送与订阅拆分，破坏性接口变更——POST /chat 不再返回 SSE 流）

---

## 〇、接口形态总览（ADR-026：发送与订阅拆分）

> 决策依据：[ADR-026](../decisions/026-chat-send-subscribe-split.md)。发送（触发 run）与订阅（收事件）拆为两个独立端点，流式定位为**体验增强**——正确性由 DB 持久化 + REST 拉取兜底，前端负责流式连接 / 重连 / 展示与订阅-发送时序。

### 三个生命周期动作，各自独立端点

| 动作 | 端点 | 说明 |
|------|------|------|
| 创建会话 | `POST /conversation/create` | 新建 conversation，归属用户由 JWT 填充；返回 `Conversation` DTO（snake_case，conversation_id 即 `id` 字段，string 序列化） |
| 订阅事件 | `GET /chat/stream?conversation_id=xxx` | SSE 订阅，conversation_id **必填**；无副作用、幂等可重入 |
| 发送消息 | `POST /chat` | 纯触发——返回 JSON 受理响应（不再返回 SSE 流） |

### 新聊天发送时序链（关键！）

```
POST /conversation/create 拿 conversation_id
  → GET /chat/stream?conversation_id=xxx 建立订阅（收到 RAW subscription-ready 就绪事件）
  → POST /chat 发送（threadId = conversation_id）
  → run 事件完整透传，RUN_STARTED 不漏收
```

- **必须先订阅、后发送**：订阅建立后 Gateway 立即推送一条 RAW 就绪确认事件
  （`{ "type": "RAW", "event": { "type": "subscription-ready", "conversationId": "..." }, "source": "gateway" }`），
  前端**收到该事件后再 POST /chat**，确保 run 首事件（RUN_STARTED）不漏收。
- **懒创建**：点「新建会话」按钮**不**调 create；真正发送首条消息时才创建（防空会话泛滥）。
- **切窗 / 新聊天**：切换历史会话窗口、或新聊天发送消息时建立订阅。

### 切窗 / 断连重订阅

- 断线 / 刷新 / 切窗后，随时重新 `GET /chat/stream` 即可恢复**订阅之后**的事件可见性。
- **断连窗口内已发生的事件不补发**（后端无回放）——切换窗口或刷新后，用 `GET /message/list` REST 拉取补齐缺失消息。
- 订阅端点无副作用，可任意重入：重复订阅 / 并发订阅均安全。

### 发送侧超时由前端控制

- `POST /chat` 返回 JSON 受理响应即「已受理、job 已入队」；worker 全挂等异常**不再**通过订阅通道注入假 `RUN_ERROR`。
- 前端基于受理响应自行控制发送侧超时 / 重试策略。

### @ag-ui/client 适配结论

官方 `@ag-ui/client` 绑定「POST 直接返回事件流」的传输假设，与新接口形态（POST 纯触发 + GET 订阅）**不符**——能适配则适配，不能适配则**弃用、前端自封装订阅层**：原生 `EventSource` 即可消费 SSE（就绪事件 + run 级关流语义清晰），后端接口形态不以该 client 的假设为准。

---

## 一、Conversation Status 枚举

`chat_conversations.status` 字段的全部合法值及前端处理策略：

| status 值 | 含义 | 触发时机 | 前端处理 |
|-----------|------|----------|----------|
| `active` | 空闲就绪 | 创建会话 / agent 执行完毕后重置 / worker stale 恢复 | 可发起新消息（`POST /chat` run 模式） |
| `running` | agent 执行中 | `POST /chat`（run）被 worker 接收后立即置为 running | **禁止**发起新请求（422 拦截）；等待订阅流事件 |
| `completed` | 正常完成 | LLM EndTurn / finish 工具触发 / MaxTokens | 可发起新消息 |
| `budget_exhausted` | 预算耗尽 | 轮次或成本超限 | 可发起新消息（如需继续需调整预算或新开话题） |
| `waiting` | 挂起待决策 | ask_user 工具触发 / Hook Suspend 决策 | **必须先回答问题**（resume 模式）才能继续；发 run 请求会 422 |
| `failed` | 执行失败 | LLM 调用不可恢复错误（400 / 网络中断） | 可发起新消息重试 |
| `stopped` | 手动停止（预留） | 未实现 | — |
| `error` | 系统错误（预留） | 未实现 | — |

### 状态流转图

```
active ──POST /chat(run)──▶ running
                               │
                    ┌──────────┼──────────┬────────────┐
                    ▼          ▼          ▼            ▼
              completed   waiting    budget_       failed
                          (ask_user)  exhausted
                          │
                    ┌─────┴─────┐
                    ▼           ▼
            POST /chat      用户取消
            (resume)        (resume cancelled)
            (resolved)           │
                │                ▼
                ▼           回到 running → completed/failed
          回到 running
          → 继续 step loop
```

### 关键拦截规则（Gateway 侧）

`POST /chat` 收到请求时，按 conversation 当前状态 + job_type 差异化处理：

| conversation status | job_type = `run`（无 resume 字段） | job_type = `resume`（带 resume 字段） |
|---------------------|------------------------------------|---------------------------------------|
| `active` | 放行 | — |
| `running` | 422 "conversation 正在运行中，请等待当前 run 完成" | 422 同左 |
| `waiting` | 422 **"你有一个待回答的问题，需要回答后才能继续！"** | 放行（走恢复流程） |
| `completed` | 放行 | — |
| `budget_exhausted` | 放行 | — |
| `failed` | 放行 | — |

---

## 二、Resume 数据结构

### 请求体（RunAgentInput）

`POST /chat` 完整请求体遵循 AG-UI 协议 `RunAgentInput`：

```typescript
interface RunAgentInput {
  /** 会话线程 ID（= conversation_id 十进制字符串） */
  threadId: string;

  /** 对话历史（resume 模式可传空数组；run 模式取末条 user 消息） */
  messages: { role: string; content?: string }[];

  /** 恢复条目——存在时 job_type = "resume"，走挂起恢复流程 */
  resume?: ResumeEntry[];

  /** 客户端建议的 runId（可选，agent 实际 runId 由后端 sink 分配） */
  runId?: string;

  /** 上一轮 runId 血缘指针（可选） */
  parentRunId?: string;

  /** 前端注册的工具（可选，当前后端不消费） */
  tools?: any[];

  /** 共享状态（可选，当前后端不消费） */
  state?: any;

  /** 附加上下文（可选，当前后端不消费） */
  context?: any;

  /** 透传属性（可选，存储到 job.extra） */
  forwardedProps?: any;
}
```

### POST /chat 响应（受理响应 ChatAcceptResponse）

`POST /chat` 返回 **JSON 受理响应**（不再返回 SSE 流）：

```typescript
interface ChatAcceptResponse {
  /** 会话 ID（string，ADR-015 雪花 ID 序列化） */
  conversationId: string;

  /** 本次发送的入队 job ID（string，排障 / 追踪句柄） */
  jobId: string;

  /** 受理状态——恒为 "accepted"（job 已入队，队列中实际状态为 pending） */
  status: "accepted";

  /** 入队任务类型：run（新消息）/ resume（恢复挂起） */
  jobType: "run" | "resume";
}
```

```json
{ "conversationId": "7493858466738606083", "jobId": "7493858466738606112", "status": "accepted", "jobType": "run" }
```

### ResumeEntry 结构

```typescript
interface ResumeEntry {
  /** 关联的中断 ID（= interrupt.id = tool_use_id，必须与中断事件一致） */
  interruptId: string;

  /** 恢复状态 */
  status: "resolved" | "cancelled";

  /** 恢复载荷（resolved 时的用户决策内容；cancelled 时可省略） */
  payload?: string | string[];
}
```

### payload 格式与 ask_user 提问类型的对应

| ask_user 的 `type` | responseSchema | payload 格式 | 示例 |
|--------------------|----------------|-------------|------|
| `text`（默认） | `{ "type": "string" }` | `string` | `"Alice"` |
| `single_select` | `{ "type": "string", "enum": [...] }` | `string`（必须是 options 之一） | `"prod"` |
| `multi_select` | `{ "type": "array", "items": { "type": "string", "enum": [...] } }` | `string[]`（必须是 options 子集） | `["auth", "payment"]` |

### 完整请求示例

**简答题回复**：

```json
{
  "threadId": "42",
  "messages": [],
  "resume": [{
    "interruptId": "call_abc123",
    "status": "resolved",
    "payload": "Alice"
  }]
}
```

**单选题回复**：

```json
{
  "threadId": "42",
  "messages": [],
  "resume": [{
    "interruptId": "call_abc123",
    "status": "resolved",
    "payload": "prod"
  }]
}
```

**多选题回复**：

```json
{
  "threadId": "42",
  "messages": [],
  "resume": [{
    "interruptId": "call_abc123",
    "status": "resolved",
    "payload": ["auth", "payment"]
  }]
}
```

**用户取消**：

```json
{
  "threadId": "42",
  "messages": [],
  "resume": [{
    "interruptId": "call_abc123",
    "status": "cancelled"
  }]
}
```

---

## 三、ask_user 工具调用的流式事件

> 所有流式事件均通过 `GET /chat/stream` 订阅通道接收（不再由 POST /chat 返回）。

### 事件序列总览

一次 ask_user 挂起的完整 SSE 事件流：

```
RUN_STARTED
  → TEXT_MESSAGE_START / TEXT_MESSAGE_CONTENT / TEXT_MESSAGE_END （如有推理文本）
  → TOOL_CALL_START
  → TOOL_CALL_ARGS（多条 delta）
  → TOOL_CALL_END
  → RUN_FINISHED { outcome: { type: "interrupt" } }
```

### TOOL_CALL_ARGS 拼接规则

`TOOL_CALL_ARGS` 事件的 `delta` 字段是 **JSON 字符串片段**，前端需要：

1. 按 `sequence` 顺序收集同一 `toolCallId` 的所有 `delta`
2. 拼接成完整 JSON 字符串
3. `JSON.parse()` 得到工具参数对象

> delta 分片边界**不固定**（取决于 LLM 输出流），单个 delta 不是完整 JSON，必须全部拼接后才能解析。

### 三种提问类型的完整拼接结果

**简答题（text）**：

```json
{"question": "请输入用户名"}
```

**单选题（single_select）**：

```json
{
  "question": "选择部署环境",
  "type": "single_select",
  "options": ["dev", "staging", "prod"]
}
```

**多选题（multi_select）**：

```json
{
  "question": "选择需要的模块",
  "type": "multi_select",
  "options": ["auth", "payment", "notification"]
}
```

### 流式事件完整序列示例（单选题）

```jsonc
// 1. RUN_STARTED（批次开始）
{"type": "RUN_STARTED", "threadId": "42", "runId": "run_xxx", "sequence": 0}

// 2. 工具调用开始（toolCallId = LLM 分配的调用 ID）
{"type": "TOOL_CALL_START", "toolCallId": "call_abc123", "toolCallName": "ask_user", "sequence": 1}

// 3. 工具调用参数增量（多条 delta，拼接后为完整 JSON）
//    delta 分片边界不固定，以下仅为示例
{"type": "TOOL_CALL_ARGS", "toolCallId": "call_abc123", "delta": "{\"question\":", "sequence": 2}
{"type": "TOOL_CALL_ARGS", "toolCallId": "call_abc123", "delta": " \"选择部署环境\"", "sequence": 3}
{"type": "TOOL_CALL_ARGS", "toolCallId": "call_abc123", "delta": ", \"type\": \"single_select\"", "sequence": 4}
{"type": "TOOL_CALL_ARGS", "toolCallId": "call_abc123", "delta": ", \"options\": [\"dev\"", "sequence": 5}
{"type": "TOOL_CALL_ARGS", "toolCallId": "call_abc123", "delta": ", \"staging\", \"prod\"]}", "sequence": 6}

// 4. 工具调用结束
{"type": "TOOL_CALL_END", "toolCallId": "call_abc123", "sequence": 7}

// 5. 挂起 → RUN_FINISHED（含完整 interrupt 信息）
{
  "type": "RUN_FINISHED",
  "threadId": "42",
  "runId": "run_xxx",
  "outcome": {
    "type": "interrupt",
    "interrupts": [{
      "id": "call_abc123",
      "reason": "input_required",
      "message": "选择部署环境",
      "responseSchema": {
        "type": "string",
        "enum": ["dev", "staging", "prod"]
      },
      "metadata": {
        "question": "选择部署环境",
        "type": "single_select",
        "options": ["dev", "staging", "prod"]
      }
    }]
  },
  "stopReason": "interrupt",
  "sequence": 8
}
```

---

## 四、Interrupt 出参 Schema

`RUN_FINISHED` 事件的 `outcome.interrupts[]` 结构：

```typescript
interface AguiInterrupt {
  /** 关联键（= tool_use_id，resume 时回填到 interruptId） */
  id: string;

  /** 中断原因 */
  reason: "input_required" | "tool_call" | "confirmation";

  /** 人类可读提示（前端兜底展示） */
  message?: string;

  /** 绑定的工具调用 ID（input_required 时为 null；tool_call 时 = id） */
  toolCallId?: string | null;

  /** 期望 resume.payload 的 JSON Schema（前端校验回复格式用） */
  responseSchema?: {
    type: "string" | "array";
    enum?: string[];           // single_select 时约束选项
    items?: { type: "string"; enum?: string[] };  // multi_select 时
  };

  /** 工具原始参数（= TOOL_CALL_ARGS 拼接的完整 JSON，前端渲染 UI 用） */
  metadata?: {
    question: string;          // 问题文本
    type?: "text" | "single_select" | "multi_select";  // 提问类型
    options?: string[];        // 选项列表（选择题才有）
  };

  /** 过期时间（ISO-8601，当前未设置） */
  expiresAt?: string;
}
```

### reason 字段含义

| reason 值 | 触发场景 | toolCallId | responseSchema | 前端 UI 建议 |
|-----------|----------|------------|----------------|-------------|
| `input_required` | ask_user 工具 | `null` | 有（按提问类型生成） | 根据 metadata.type 渲染输入框 / 单选 / 多选 |
| `tool_call` | Hook Suspend 拦截 | 有（绑定工具审计链路） | 无 | 审批确认对话框 |

---

## 五、ID 对应关系（关键！）

全链路的 ID 映射，**前端必须保证一致性**：

```
TOOL_CALL_START.toolCallId
  = TOOL_CALL_ARGS.toolCallId
  = TOOL_CALL_END.toolCallId
  = interrupt.id
  = resume[].interruptId
```

这个值是 LLM 分配的工具调用 ID（如 `call_abc123`），贯穿「工具调用流式 → 中断事件 → 恢复请求」全链路。

---

## 六、前端适配建议

### 1. 订阅层封装（ADR-026 前端职责）

订阅层建议封装为一次性职责，内部处理：

- **建立订阅**：`GET /chat/stream?conversation_id=xxx`（携带 Bearer token），用原生 `EventSource` 或 fetch-SSE 均可（EventSource 不支持自定义 header 时，可用 fetch + ReadableStream 或带 token 的 query/header 方案）。
- **就绪确认**：收到 `RAW subscription-ready` 事件后才允许发送（`POST /chat`），保证 run 首事件不漏收。
- **重连**：断线（`onerror` / 流意外关闭）后自动重新订阅——订阅端点幂等可重入，无需特殊状态。
- **关流**：收到 `RUN_FINISHED` / `RUN_ERROR` 后流由后端关闭，前端据此清理订阅状态。
- **补拉**：重连 / 切窗后，用 `GET /message/list` 拉取断连窗口内的消息（后端不补发事件）。

### 2. 不需要拼接 delta 的简化方案

如果前端不需要「边流式边展示工具调用参数」的实时效果，可以**跳过 TOOL_CALL_ARGS 的拼接**，直接从 `RUN_FINISHED` 的 `interrupts[].metadata` 读取完整工具参数——后端已透传原始参数。

### 3. 中断渲染决策树

```
收到 RUN_FINISHED { outcome.type === "interrupt" }
  │
  ├─ 遍历 interrupts[]
  │    │
  │    ├─ interrupt.reason === "input_required"
  │    │    └─ 读 metadata.type 决定渲染：
  │    │         ├─ "text"           → 文本输入框
  │    │         ├─ "single_select"  → 单选按钮组（options）
  │    │         └─ "multi_select"   → 多选复选框组（options）
  │    │
  │    └─ interrupt.reason === "tool_call"
  │         └─ 渲染审批确认对话框（允许 / 拒绝）
  │
  └─ 用户操作后构造 resume[] 发送 POST /chat
       ├─ resolved → payload = 用户输入/选择值
       └─ cancelled → 无 payload
```

### 4. 状态轮询建议

前端可通过 `GET /conversation/{id}` 查询 `status` 字段判断当前会话状态，决定 UI 展示：

- `running` → 展示 loading / 流式输出区
- `waiting` → 展示中断卡片（ask_user 提问 UI）
- `completed` / `failed` / `budget_exhausted` → 展示输入框允许下一轮

### 5. SSE 订阅连接生命周期（ADR-026）

- `GET /chat/stream` 返回 `text/event-stream`，每行格式：`data: {AG-UI 事件 JSON}\n\n`
- **首条 data 恒为订阅就绪 RAW 事件**（`subscription-ready`），随后为 AG-UI 协议事件
- 收到 `RUN_FINISHED` 或 `RUN_ERROR` 后流自动关闭
- **无 idle 假 RUN_ERROR**：无 run 期间 keep-alive 长挂（每 15s 发送 SSE comment `: keep-alive`）——发送侧超时由前端基于 POST 受理响应自行控制
- 客户端断开 → 后端自动取消 redis 订阅，无残留
