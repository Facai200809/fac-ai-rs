# FacAI 前端适配指南

> **适用范围**：`POST /chat` 端点的请求 / 响应数据格式，覆盖 conversation 状态机、ask_user 中断 / 恢复流程、流式事件拼接。
>
> **生成日期**：2026-08-12

---

## 一、Conversation Status 枚举

`chat_conversations.status` 字段的全部合法值及前端处理策略：

| status 值 | 含义 | 触发时机 | 前端处理 |
|-----------|------|----------|----------|
| `active` | 空闲就绪 | 创建会话 / agent 执行完毕后重置 / worker stale 恢复 | 可发起新消息（`POST /chat` run 模式） |
| `running` | agent 执行中 | `POST /chat`（run）被 worker 接收后立即置为 running | **禁止**发起新请求（422 拦截）；等待 SSE 流事件 |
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

### 1. 不需要拼接 delta 的简化方案

如果前端不需要「边流式边展示工具调用参数」的实时效果，可以**跳过 TOOL_CALL_ARGS 的拼接**，直接从 `RUN_FINISHED` 的 `interrupts[].metadata` 读取完整工具参数——后端已透传原始参数。

### 2. 中断渲染决策树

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

### 3. 状态轮询建议

前端可通过 `GET /conversation/{id}` 查询 `status` 字段判断当前会话状态，决定 UI 展示：

- `running` → 展示 loading / 流式输出区
- `waiting` → 展示中断卡片（ask_user 提问 UI）
- `completed` / `failed` / `budget_exhausted` → 展示输入框允许下一轮

### 4. SSE 连接生命周期

- `POST /chat` 返回 `text/event-stream`，每行格式：`data: {AG-UI 事件 JSON}\n\n`
- 收到 `RUN_FINISHED` 或 `RUN_ERROR` 后流自动关闭
- 120s 无事件（worker 未启动）后端发送 `RUN_ERROR` 兜底关闭
- 每 15s 发送 SSE comment（`: keep-alive\n\n`）防止代理超时
