# AG-UI 协议说明书

> **协议全称**：Agent-User Interaction Protocol（AG-UI）
> **协议版本**：0.0.57（latest stable，npm `@ag-ui/core`）
> **官方发布时间**：2025-04-30（首发 0.0.27）；当前 stable 发布于 2026-06-12
> **最新 canary**：0.1.1-canary.beta.0（2026-07-30）
> **官方仓库**：[github.com/ag-ui-protocol/ag-ui](https://github.com/ag-ui-protocol/ag-ui)
> **官方文档**：[docs.ag-ui.com](https://docs.ag-ui.com)
> **发起方**：CopilotKit（MIT 许可，托管于独立组织 `ag-ui-protocol`）
> **说明书编写日期**：2026-08-09
> **说明书依据**：官方仓库 `docs/concepts/events.mdx`（main 分支 2026-08-09 快照）+ npm registry 版本记录
>
> **本文件是项目 AG-UI 协议合规的唯一权威参考**（ADR-012、coding-rule.md §13）。新增/修改流式事件时 MUST 逐条核对本说明书。

---

## 一、协议定位

AG-UI 是 **agent 后端与用户前端之间的标准化事件协议**。

| 协议 | 层级 | 管什么 |
|------|------|--------|
| **AG-UI** | agent ↔ 用户/前端 | 事件流（本协议） |
| A2A | agent ↔ agent | agent 协作 |
| MCP | agent ↔ 工具 | 工具调用 |

核心抽象：`run(input: RunAgentInput) → Observable<BaseEvent>`——一个输入，一个事件流输出。

---

## 二、传输方式

| 传输 | 说明 |
|------|------|
| **SSE**（默认） | `text/event-stream`，每条 `data:` 一行事件 JSON，文本可调试 |
| WebSocket | 官方支持 |
| webhook | 官方支持 |
| protobuf | 官方 `@ag-ui/proto`，二进制编码（4 字节长度前缀），吞吐敏感场景 |

官方参考 HTTP 实现：POST `/` 接收 `RunAgentInput`，响应为事件流。

---

## 三、消息模型

消息是**带 `role` 判别器的扁平对象**（无 parts 嵌套结构）：

```typescript
interface BaseMessage {
  id: string;               // 消息唯一标识
  role: string;             // 见下表
  content?: string;         // 文本内容
  name?: string;            // 发送方名称
  encryptedContent?: string; // 加密内容（ZDR/store:false 场景）
}
```

| role | 类型名 | 关键字段 | 说明 |
|------|--------|----------|------|
| `user` | UserMessage | `content: string \| InputContent[]` | 文本或多模态（image/audio/video/document） |
| `assistant` | AssistantMessage | `content?`, `toolCalls?: ToolCall[]` | agent 输出；工具调用内嵌 |
| `system` | SystemMessage | `content` | 系统指令 |
| `tool` | ToolMessage | `content`, `toolCallId`, `error?` | 工具执行结果 |
| `developer` | DeveloperMessage | `content` | 内部/调试消息 |
| `activity` | ActivityMessage | `activityType`, `content: Record` | **仅前端消费**，不回传模型 |
| `reasoning` | ReasoningMessage | `content`, `encryptedValue?` | 推理内容（可见摘要或加密） |

```typescript
interface ToolCall {
  id: string;
  type: "function";
  function: { name: string; arguments: string }; // arguments 为 JSON 编码字符串
}
```

---

## 四、运行模型（Run 生命周期）

### 4.1 输入契约

```typescript
interface RunAgentInput {
  threadId: string;        // 会话线程 ID（同一会话所有 run 共享）
  runId: string;           // 本次运行 ID
  parentRunId?: string;    // 血缘指针（分支/时间回溯）
  state: any;              // 共享状态（双向同步）
  messages: Message[];     // 完整对话历史
  tools: Tool[];           // 前端注册的工具
  context: Context[];      // 附加上下文
  forwardedProps: any;     // 自定义透传字段
  resume?: ResumeEntry[];  // 中断恢复
}
```

### 4.2 生命周期

```
RUN_STARTED ──► (STEP_STARTED / STEP_FINISHED)* ──► RUN_FINISHED（成功/中断）
                                     └────────────► RUN_ERROR（失败，此后无更多事件）
```

- `RUN_STARTED` 与 `RUN_FINISHED` / `RUN_ERROR` 是**必发边界**。
- `STEP_*` 事件可选，可多次。

### 4.3 Interrupt（人机协同）

agent 需要用户审批/补充输入时，终止当前 run 并声明中断：

```typescript
RUN_FINISHED {
  threadId, runId,
  outcome: {
    type: "interrupt",
    interrupts: [{
      id: string,              // 关联键
      reason: string,          // "tool_call" | "input_required" | "confirmation" | "<framework>:<name>"
      message?: string,        // 人类可读提示
      toolCallId?: string,     // 绑定到 TOOL_CALL_* 序列
      responseSchema?: JsonSchema,
      expiresAt?: string,      // ISO-8601 TTL
      metadata?: Record<string, any>,
    }]
  }
}
```

客户端在新 run 的 `RunAgentInput.resume` 中回复：

```typescript
resume: [{ interruptId: string, status: "resolved" | "cancelled", payload?: any }]
```

---

## 五、事件词汇表（协议核心）

### 5.0 BaseEvent

所有事件继承以下基础属性：

| 属性 | 类型 | 说明 |
|------|------|------|
| `type` | string | 事件类型标识（`SCREAMING_SNAKE_CASE`） |
| `timestamp` | number? | 事件创建时间戳（可选） |
| `rawEvent` | any? | 原始事件数据（转换前，可选） |

> schema 带 `passthrough`，允许自定义扩展字段（如 `sequence`、`sessionId`），消费端可忽略。

### 5.1 生命周期事件

| 事件 type | 字段 | 语义 | 适用场景 |
|-----------|------|------|----------|
| `RUN_STARTED` | `threadId: string`（必选）<br>`runId: string`（必选）<br>`parentRunId?: string`（可选）<br>`input?: RunAgentInput`（可选） | 一次 agent run 开始，分配 runId | **必发**：每轮推理的首个事件；前端初始化 UI |
| `RUN_FINISHED` | `threadId: string`（必选）<br>`runId: string`（必选）<br>`result?: any`（可选，根级，向后兼容）<br>`outcome?: { type: "success" } \| { type: "interrupt", interrupts: Interrupt[] }`（可选，省略视为正常完成） | 一次 agent run 正常结束 | **必发**：每轮推理的末尾事件（成功或中断） |
| `RUN_ERROR` | `message: string`（必选）<br>`code?: string`（可选） | agent run 失败终止，此后无更多事件 | **必发**：出错时的末尾事件 |
| `STEP_STARTED` | `stepName: string`（必选） | 一个内部步骤/节点开始 | 可选：复杂操作分阶段展示进度 |
| `STEP_FINISHED` | `stepName: string`（必选） | 一个内部步骤/节点完成 | 可选：与 STEP_STARTED 配对 |

### 5.2 文本消息事件（三段式流）

```
TEXT_MESSAGE_START → TEXT_MESSAGE_CONTENT(×N) → TEXT_MESSAGE_END
```

| 事件 type | 字段 | 语义 | 适用场景 |
|-----------|------|------|----------|
| `TEXT_MESSAGE_START` | `messageId: string`（必选）<br>`role: "developer" \| "system" \| "assistant" \| "user" \| "tool"`（必选） | 文本消息开始，分配 messageId | LLM 文本输出流开始；前端创建消息气泡 |
| `TEXT_MESSAGE_CONTENT` | `messageId: string`（必选，与 START 一致）<br>`delta: string`（必选，非空） | 文本增量块 | token 级流式文本；前端拼接 delta |
| `TEXT_MESSAGE_END` | `messageId: string`（必选） | 文本消息结束，无更多内容 | 前端落定渲染 |
| `TEXT_MESSAGE_CHUNK` | `messageId?: string`（首个 chunk 必选）<br>`role?: string`（可选）<br>`delta?: string`（可选） | **便捷事件**：自动展开为 START→CONTENT→END | 简化实现，无需手动管理三段式 |

### 5.3 工具调用事件（三段式流）

```
TOOL_CALL_START → TOOL_CALL_ARGS(×N) → TOOL_CALL_END → [TOOL_CALL_RESULT]
```

| 事件 type | 字段 | 语义 | 适用场景 |
|-----------|------|------|----------|
| `TOOL_CALL_START` | `toolCallId: string`（必选）<br>`toolCallName: string`（必选）<br>`parentMessageId?: string`（可选） | 工具调用开始 | agent 发起工具调用；前端显示工具卡片 |
| `TOOL_CALL_ARGS` | `toolCallId: string`（必选）<br>`delta: string`（必选，JSON 片段） | 工具参数增量块 | 流式参数（JSON 片段拼接） |
| `TOOL_CALL_END` | `toolCallId: string`（必选） | 工具调用参数传输完毕 | 前端落定参数展示 |
| `TOOL_CALL_RESULT` | `messageId: string`（必选）<br>`toolCallId: string`（必选）<br>`content: string`（必选）<br>`role?: "tool"`（可选） | 工具执行结果（一次性完整送达） | 工具执行完成后推送结果 |
| `TOOL_CALL_CHUNK` | `toolCallId?: string`<br>`toolCallName?: string`<br>`parentMessageId?: string`<br>`delta?: string` | **便捷事件**：自动展开为 START→ARGS→END | 简化实现 |

### 5.4 状态管理事件（快照-增量模式）

| 事件 type | 字段 | 语义 | 适用场景 |
|-----------|------|------|----------|
| `STATE_SNAPSHOT` | `snapshot: any`（必选） | 完整状态快照 | 初始同步 / 断线重连；前端**替换**整个状态 |
| `STATE_DELTA` | `delta: JsonPatchOperation[]`（必选，RFC 6902） | 增量状态更新（JSON Patch） | 频繁状态变更的高效同步 |
| `MESSAGES_SNAPSHOT` | `messages: Message[]`（必选） | 完整对话历史快照 | 初始化聊天记录 / 连接中断后重同步 |

> MESSAGES_SNAPSHOT 对 activity / reasoning 角色消息是 all-or-nothing：如果快照包含某角色消息，则是该角色的完整集合。

### 5.5 推理事件

```
REASONING_START → REASONING_MESSAGE_START → REASONING_MESSAGE_CONTENT(×N) → REASONING_MESSAGE_END → REASONING_END
```

| 事件 type | 字段 | 语义 | 适用场景 |
|-----------|------|------|----------|
| `REASONING_START` | `messageId: string`（必选） | 推理过程开始 | 标记一段推理上下文 |
| `REASONING_MESSAGE_START` | `messageId: string`（必选）<br>`role: "reasoning"`（必选） | 推理消息开始 | 可见推理摘要流式开始 |
| `REASONING_MESSAGE_CONTENT` | `messageId: string`（必选）<br>`delta: string`（必选，非空） | 推理内容增量块 | token 级流式推理 |
| `REASONING_MESSAGE_END` | `messageId: string`（必选） | 推理消息结束 | 前端落定推理渲染 |
| `REASONING_MESSAGE_CHUNK` | `messageId?: string`<br>`delta?: string` | **便捷事件**：自动展开 START→CONTENT→END | 简化实现 |
| `REASONING_END` | `messageId: string`（必选） | 推理过程结束 | 标记推理上下文关闭 |
| `REASONING_ENCRYPTED_VALUE` | `subtype: "message" \| "tool-call"`（必选）<br>`entityId: string`（必选）<br>`encryptedValue: string`（必选） | 附加加密推理链 | store:false / ZDR 场景的状态延续；客户端不透明存储转发 |

### 5.6 活动事件（快照-增量模式）

| 事件 type | 字段 | 语义 | 适用场景 |
|-----------|------|------|----------|
| `ACTIVITY_SNAPSHOT` | `messageId: string`（必选）<br>`activityType: string`（必选，如 `"PLAN"` / `"SEARCH"`）<br>`content: Record<string, any>`（必选）<br>`replace?: boolean`（可选，默认 true） | 活动完整快照 | 结构化进度展示（进度条/步骤清单）；**仅前端消费，不进模型上下文** |
| `ACTIVITY_DELTA` | `messageId: string`（必选）<br>`activityType: string`（必选）<br>`patch: JsonPatchOperation[]`（必选，RFC 6902） | 活动增量更新 | 活动内容的 JSON Patch 增量 |

### 5.7 特殊事件

| 事件 type | 字段 | 语义 | 适用场景 |
|-----------|------|------|----------|
| `RAW` | `event: any`（必选）<br>`source?: string`（可选） | 透传外部系统事件 | 非 AG-UI 事件的标准化封装 |
| `CUSTOM` | `name: string`（必选）<br>`value: any`（必选） | 应用自定义事件 | 协议未覆盖的扩展能力（如成本/用量展示） |

### 5.8 Draft 事件（草案，可能变更）

| 事件 type | 字段 | 语义 | 状态 |
|-----------|------|------|------|
| `META_EVENT` | `metaType: string`<br>`payload: any` | 独立于 agent run 的标注/信号（如用户反馈） | **DRAFT** |

---

## 六、已废弃事件（Deprecated，1.0.0 移除）

| 废弃事件 | 替代事件 |
|---------|---------|
| `THINKING_START` | `REASONING_START` |
| `THINKING_END` | `REASONING_END` |
| `THINKING_TEXT_MESSAGE_START` | `REASONING_MESSAGE_START` |
| `THINKING_TEXT_MESSAGE_CONTENT` | `REASONING_MESSAGE_CONTENT` |
| `THINKING_TEXT_MESSAGE_END` | `REASONING_MESSAGE_END` |

> **MUST NOT 使用已废弃事件**（coding-rule.md §13.2）。

---

## 七、完整事件类型清单（速查）

### 当前生效事件（30 个）

| # | 事件 type | 类别 |
|---|-----------|------|
| 1 | `RUN_STARTED` | 生命周期 |
| 2 | `RUN_FINISHED` | 生命周期 |
| 3 | `RUN_ERROR` | 生命周期 |
| 4 | `STEP_STARTED` | 生命周期 |
| 5 | `STEP_FINISHED` | 生命周期 |
| 6 | `TEXT_MESSAGE_START` | 文本消息 |
| 7 | `TEXT_MESSAGE_CONTENT` | 文本消息 |
| 8 | `TEXT_MESSAGE_END` | 文本消息 |
| 9 | `TEXT_MESSAGE_CHUNK` | 文本消息（便捷） |
| 10 | `TOOL_CALL_START` | 工具调用 |
| 11 | `TOOL_CALL_ARGS` | 工具调用 |
| 12 | `TOOL_CALL_END` | 工具调用 |
| 13 | `TOOL_CALL_RESULT` | 工具调用 |
| 14 | `TOOL_CALL_CHUNK` | 工具调用（便捷） |
| 15 | `STATE_SNAPSHOT` | 状态管理 |
| 16 | `STATE_DELTA` | 状态管理 |
| 17 | `MESSAGES_SNAPSHOT` | 状态管理 |
| 18 | `REASONING_START` | 推理 |
| 19 | `REASONING_MESSAGE_START` | 推理 |
| 20 | `REASONING_MESSAGE_CONTENT` | 推理 |
| 21 | `REASONING_MESSAGE_END` | 推理 |
| 22 | `REASONING_MESSAGE_CHUNK` | 推理（便捷） |
| 23 | `REASONING_END` | 推理 |
| 24 | `REASONING_ENCRYPTED_VALUE` | 推理 |
| 25 | `ACTIVITY_SNAPSHOT` | 活动 |
| 26 | `ACTIVITY_DELTA` | 活动 |
| 27 | `RAW` | 特殊 |
| 28 | `CUSTOM` | 特殊 |
| 29 | `META_EVENT` | 特殊（Draft） |

### 已废弃事件（5 个）

| # | 废弃事件 type |
|---|-------------|
| 30 | `THINKING_START` |
| 31 | `THINKING_END` |
| 32 | `THINKING_TEXT_MESSAGE_START` |
| 33 | `THINKING_TEXT_MESSAGE_CONTENT` |
| 34 | `THINKING_TEXT_MESSAGE_END` |

---

## 八、版本沿革

| 时点 | 事实 |
|------|------|
| 2025-04-30 | `@ag-ui/core` 首发 0.0.27（16 事件 + role 消息模型） |
| 2025-05 | 正式开源发布（CopilotKit 宣布） |
| 2025-08-12 | 官方 Rust SDK（ag-ui-core / ag-ui-client 0.1.0）发布 |
| 2025 下半年 | THINKING_* → REASONING_* 演进；TOOL_CALL_RESULT、CHUNK 便捷事件、ACTIVITY_* 加入 |
| 2026-02 ~ 03 | 多模态输入加入；AWS Bedrock AgentCore 支持 |
| 2026-06-12 | **当前 stable 0.0.57** |
| 2026-07-30 | 0.1.1-canary.beta.0（最新 canary，含 interrupt-aware 生命周期） |

> 协议仍处 0.x 快速演进期（无 1.0），事件类型持续增补。

---

## 九、MAS-Rust 项目实现现状映射

| AG-UI 标准事件 | 项目实现状态 | 实现位置 |
|---------------|-------------|---------|
| `RUN_STARTED` | ✅ 已实现 | `agui.rs::AguiEvent::RunStarted` |
| `RUN_FINISHED` | ✅ 已实现（outcome=success） | `agui.rs::AguiEvent::RunFinished` |
| `RUN_ERROR` | ✅ 已实现 | `agui.rs::AguiEvent::RunError` |
| `TEXT_MESSAGE_START` | ✅ 已实现（role=assistant） | `agui.rs::AguiEvent::TextMessageStart` |
| `TEXT_MESSAGE_CONTENT` | ✅ 已实现 | `agui.rs::AguiEvent::TextMessageContent` |
| `TEXT_MESSAGE_END` | ✅ 已实现 | `agui.rs::AguiEvent::TextMessageEnd` |
| `REASONING_MESSAGE_START` | ✅ 已实现（role=reasoning） | `agui.rs::AguiEvent::ReasoningMessageStart` |
| `REASONING_MESSAGE_CONTENT` | ✅ 已实现 | `agui.rs::AguiEvent::ReasoningMessageContent` |
| `REASONING_MESSAGE_END` | ✅ 已实现 | `agui.rs::AguiEvent::ReasoningMessageEnd` |
| `TOOL_CALL_START` | ✅ 已实现 | `agui.rs::AguiEvent::ToolCallStart` |
| `TOOL_CALL_ARGS` | ✅ 已实现 | `agui.rs::AguiEvent::ToolCallArgs` |
| `TOOL_CALL_END` | ✅ 已实现 | `agui.rs::AguiEvent::ToolCallEnd` |
| `STEP_STARTED/FINISHED` | ⛔ 不做（可选事件，turn 粒度够用） | — |
| `TEXT_MESSAGE_CHUNK` | ⛔ 不做（语法糖，已用三段式） | — |
| `TOOL_CALL_RESULT` | 🔴 Phase 2（P2-02） | — |
| `STATE_SNAPSHOT/DELTA` | 🟡 Phase 2（P2-03） | — |
| `MESSAGES_SNAPSHOT` | 🟡 Phase 2（P2-04） | — |
| `REASONING_START/END` | ⛔ 不做（可选外层包装） | — |
| `REASONING_MESSAGE_CHUNK` | ⛔ 不做（语法糖，已用三段式） | — |
| `REASONING_ENCRYPTED_VALUE` | ⛔ 不做（无 ZDR 需求） | — |
| `ACTIVITY_*` | ⛔ 不做（canary 不稳定） | — |
| `TOOL_CALL_CHUNK` | ⛔ 不做（语法糖，已用三段式） | — |
| `RAW` | ✅ 已实现 | `agui.rs::AguiEvent::Raw` |
| `CUSTOM` | ⛔ 不做（RAW 已覆盖） | — |
| `META_EVENT` | ⛔ 不做（Draft 状态） | — |
| Interrupt（RUN_FINISHED outcome） | 🔴 Phase 2（P2-01） | — |

> 扩展字段（passthrough）：`sequence`（u64）、`sessionId`（string?）、`turn`（usize?）、`stopReason`（string?）。
>
> **Phase 2 范围**（总纲 `docs/design/ag-ui-phase2-总纲设计.md`，ADR-007 修订）：
> - 🔴 **Phase 2 纳入（4 项）**：Interrupt/Resume（P2-01）、TOOL_CALL_RESULT（P2-02）、STATE_SNAPSHOT/DELTA（P2-03）、MESSAGES_SNAPSHOT（P2-04）
> - ⛔ **明确不做（12 个事件变体 + protobuf 出口）**：STEP_*、CHUNK 便捷事件（3 种）、REASONING_START/END、REASONING_ENCRYPTED_VALUE、ACTIVITY_*、CUSTOM、META_EVENT、protobuf 出口——不做理由见总纲 §五

---

## 参考资料

- [官方事件文档 events.mdx](https://github.com/ag-ui-protocol/ag-ui/blob/main/docs/concepts/events.mdx)（本说明书主要依据）
- [官方中断机制 interrupts.mdx](https://github.com/ag-ui-protocol/ag-ui/blob/main/docs/concepts/interrupts.mdx)
- [官方消息模型 messages.mdx](https://github.com/ag-ui-protocol/ag-ui/blob/main/docs/concepts/messages.mdx)
- [npm @ag-ui/core](https://www.npmjs.com/package/@ag-ui/core)（版本记录）
- [AG-UI 协议调研报告](./ag-ui-协议调研报告.md)（项目既有调研，含生态/SDK/勘误）
