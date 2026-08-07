# AG-UI（Agent-User Interaction）协议调研报告

> 调研对象：AG-UI 开放协议（CopilotKit 发起，官方仓库 `github.com/ag-ui-protocol/ag-ui`，官方站点 ag-ui.com）。
> 调研时间：2026-08-07。
>
> 本文基于官方仓库（main 分支 2026-08-07 快照）、官方文档（docs.ag-ui.com 对应 markdown 源）、
> npm/PyPI/crates.io 发布记录及 2026-08-06 的第三方深度解读交叉核验；
> **协议字段级细节均取自官方 spec，置信度高**。与旧版报告（因网络受限、字段未核验）的差异见第 10 节勘误表。

---

## 一、AG-UI 是什么

AG-UI（Agent-User Interaction Protocol）是 **agent 后端与用户前端之间的标准化事件协议**，由
CopilotKit 团队（创始人 Atai Barkai / Uli Barkai，西雅图初创，GitHub 上标注 "Makers of the AG-UI Protocol"）
于 2025 年 4 月底发布、5 月正式开源，MIT 许可，托管于独立组织 `ag-ui-protocol`。

一句话定位：**MCP 给 Agent 装上了手（工具），A2A 给了 Agent 同事（协作），AG-UI 给了 Agent 一张脸（界面）**。

- 官方定位：*"AG-UI is an open, lightweight, event-based protocol that standardizes how AI agents connect to user-facing applications."*
- 官方仓库约 1.5 万 star（2026-08），已收录于 ThoughtWorks Technology Radar（Platform，2026-04 更新）。
- 治理现状：仍由 CopilotKit 主导（相对 MCP 的 Anthropic 治理、A2A 的 Linux Foundation 治理，中立性弱一档）；
  CopilotKit 2026-05 完成 2050 万美元 A 轮（累计 2700 万美元，Glilot Capital 领投）。

### 1.1 协议栈中的位置

```
┌─────────────────────────────────────────────┐
│  AG-UI     agent ↔ 用户/前端（本协议）        │
│  A2UI      agent → UI 组件描述（生成式 UI）    │  ← Google 2026-07 v0.9 开源，与 AG-UI 互补
├─────────────────────────────────────────────┤
│  A2A       agent ↔ agent（Google 发起，已入    │
│            Linux Foundation）                 │
├─────────────────────────────────────────────┤
│  MCP       agent ↔ 工具（Anthropic 发起）     │
└─────────────────────────────────────────────┘
```

- AG-UI 与 MCP、A2A 是**互补关系**：MCP 管工具、A2A 管 agent 协作、AG-UI 管面向用户的呈现。
  官方仓库提供 `@ag-ui/mcp-middleware`、`@ag-ui/a2a-middleware` 握手层，让 AG-UI 客户端可直接使用
  MCP/A2A 协议背后的 agent。
- 生成式 UI 规范（A2UI / Open-JSON-UI / MCP-UI）定义"UI 长什么样"，AG-UI 定义"UI 内容如何流动"，可叠加使用。

### 1.2 设计要点

| 特性 | 内容 |
|------|------|
| 事件驱动 | 协议词汇表是**类型化事件流**（约 16 个原始事件 + 扩展），非消息对象树 |
| 传输无关 | SSE（默认）/ WebSocket / webhook / 官方 protobuf 二进制编码均可承载 |
| 宽松匹配 | 事件 schema 允许 `passthrough` 扩展字段；事件只需"AG-UI 兼容"而非严格一致 |
| 中间件层 | 各框架通过适配器把原生事件翻译为 AG-UI 事件，无需改造框架内核 |
| 双向 | 输入（RunAgentInput）+ 输出（事件流）；中断/恢复（interrupt/resume）支持人机协同 |
| 状态同步 | STATE_SNAPSHOT + STATE_DELTA（RFC 6902 JSON Patch）快照-增量模式 |

---

## 二、消息模型（role 判别）

消息是**带 role 判别器的扁平对象**（不存在"消息套 parts"的嵌套结构）：

```typescript
interface BaseMessage {
  id: string            // 消息唯一标识
  role: string          // "user" | "assistant" | "system" | "tool" | "developer" | "activity" | "reasoning"
  content?: string      // 文本内容（可空，assistant 可只带 toolCalls）
  name?: string         // 发送方名称
  encryptedContent?: string  // 加密内容（隐私保持的状态延续，ZDR/store:false 场景）
}
```

| 消息类型 | 关键字段 | 说明 |
|----------|----------|------|
| `UserMessage` | `content: string \| InputContent[]` | 文本或多模态输入（image/audio/video/document，source 为 data \| url + mimeType） |
| `AssistantMessage` | `content?`, `toolCalls?: ToolCall[]` | agent 输出；工具调用内嵌于 assistant 消息 |
| `SystemMessage` | `content` | 系统指令 |
| `ToolMessage` | `content`, `toolCallId`, `error?`, `encryptedValue?` | 工具执行结果，`toolCallId` 回链 |
| `ActivityMessage` | `activityType`, `content: Record` | **仅前端消费**（进度条/步骤清单），不回传给模型 |
| `DeveloperMessage` | `content` | 内部/调试消息 |
| `ReasoningMessage` | `content`, `encryptedValue?` | 推理内容（可见摘要或加密），可跨轮回传 |

```typescript
interface ToolCall {
  id: string                    // 工具调用唯一 ID
  type: "function"
  function: { name: string; arguments: string }  // arguments 为 JSON 编码字符串
}
```

**注意**：工具调用是 assistant 消息的内嵌字段，但**流式传输时走独立事件**（见下节 TOOL_CALL_*）。

---

## 三、事件模型（协议核心词汇表）

### 3.1 事件基类与原始 16 事件

所有事件继承 `BaseEvent`：`{ type: EventType, timestamp?: number, rawEvent?: any }`，schema 带
`passthrough`（允许自定义扩展字段）。**原始 16 个标准事件**（2025-04-30 首发 npm 包即为此结构）分五类：

| 类别 | 事件 | 语义 |
|------|------|------|
| 生命周期 | `RUN_STARTED` / `RUN_FINISHED` / `RUN_ERROR` | 一次 run 的起止与失败（必发） |
| 生命周期 | `STEP_STARTED` / `STEP_FINISHED` | 内部步骤/节点粒度进度（可选） |
| 文本消息 | `TEXT_MESSAGE_START` → `TEXT_MESSAGE_CONTENT`(×N) → `TEXT_MESSAGE_END` | token 级流式文本，三段式 |
| 工具调用 | `TOOL_CALL_START` → `TOOL_CALL_ARGS`(×N) → `TOOL_CALL_END` | 工具参数流式 |
| 状态管理 | `STATE_SNAPSHOT` / `STATE_DELTA` / `MESSAGES_SNAPSHOT` | 全量快照 / JSON Patch 增量 / 会话历史快照 |
| 特殊 | `RAW` / `CUSTOM` | 透传外部事件 / 应用自定义扩展 |

后续演进新增（现共约 30 个事件类型）：

| 类别 | 事件 | 语义 |
|------|------|------|
| 工具 | `TOOL_CALL_RESULT` | 工具执行结果（完整一次性送达） |
| 便捷 | `TEXT_MESSAGE_CHUNK` / `TOOL_CALL_CHUNK` | 自动展开为 三段式的便捷事件 |
| 推理 | `REASONING_START` / `REASONING_MESSAGE_START` / `REASONING_MESSAGE_CONTENT` / `REASONING_MESSAGE_END` / `REASONING_MESSAGE_CHUNK` / `REASONING_END` | 推理过程流式（取代已弃用的 `THINKING_*`，1.0.0 移除） |
| 推理 | `REASONING_ENCRYPTED_VALUE` | 附加加密推理链（subtype: "message" \| "tool-call" + entityId + encryptedValue） |
| 活动 | `ACTIVITY_SNAPSHOT` / `ACTIVITY_DELTA` | 结构化活动进度（仅前端，不进模型上下文） |

### 3.2 关键事件字段（官方 schema）

```typescript
// 生命周期
RUN_STARTED  { threadId, runId, parentRunId?, input? }
RUN_FINISHED { threadId, runId, result?, outcome?: { type: "success" } | { type: "interrupt", interrupts: Interrupt[] } }
RUN_ERROR    { message, code? }   // 官方 schema 无 threadId/runId（如需可作扩展字段）

// 文本三段式
TEXT_MESSAGE_START   { messageId, role: "developer"|"system"|"assistant"|"user", name? }
TEXT_MESSAGE_CONTENT { messageId, delta }        // delta 非空
TEXT_MESSAGE_END     { messageId }

// 工具三段式
TOOL_CALL_START { toolCallId, toolCallName, parentMessageId? }
TOOL_CALL_ARGS  { toolCallId, delta }            // delta 为 JSON 片段
TOOL_CALL_END   { toolCallId }
TOOL_CALL_RESULT{ messageId, toolCallId, content, role?: "tool" }

// 状态
STATE_SNAPSHOT { snapshot }                      // 完整状态对象
STATE_DELTA    { delta: JsonPatchOperation[] }   // RFC 6902
MESSAGES_SNAPSHOT { messages: Message[] }

// 特殊
RAW    { event, source? }
CUSTOM { name, value }
```

**三段式流的设计意图**：前端在 START 时即可创建 UI 占位（消息气泡、工具卡片），随 CONTENT 渐进填充，
END 时落定——流式体验由协议结构保证，而非前端 hack。这与 MAS 现有 `TextStart/Delta/End` 生命周期**同构**。

### 3.3 推理事件与"可验证性"澄清

- 协议**没有**旧版报告所称的 `reasoning.signature` 字段（推理签名防伪造）。
- 实际能力是 `REASONING_ENCRYPTED_VALUE`：把 LLM 内部 chain-of-thought **加密**后附到消息或工具调用上，
  客户端不透传明文、只做不透明存储与转发，仅 agent（或授权后端）可解密——用于 `store:false` /
  ZDR（零数据留存）场景。设计灵感来自 OpenAI ZTR（encrypted reasoning items）与 Gemini Thought Signatures。

---

## 四、运行模型（Run 生命周期与中断）

### 4.1 输入契约

```typescript
interface RunAgentInput {
  threadId: string        // 会话线程 ID，同一会话内所有 run 共享
  runId: string           // 本次运行 ID，每次触发新生成
  parentRunId?: string    // 分支/时间回溯的血缘指针（可选）
  state: any              // 共享状态（双向：agent 推送，用户修改后随下次 run 回传）
  messages: Message[]     // 完整对话历史
  tools: Tool[]           // 前端注册的工具（名称 + JSON Schema），供 agent 回调前端能力
  context: Context[]      // 附加上下文（页面信息、用户资料等）
  forwardedProps: any     // 自定义透传字段，协议不解释
  resume?: ResumeEntry[]  // 中断恢复（见 4.3）
}
```

协议核心抽象只有一个接口：`run(input: RunAgentInput) → Observable<BaseEvent>`。

### 4.2 生命周期（官方状态语义）

```
RUN_STARTED ──► (STEP_STARTED/STEP_FINISHED)* ──► RUN_FINISHED（成功/中断）
                                    └──────────► RUN_ERROR（失败，此后无更多事件）
```

- `RUN_STARTED` 与 `RUN_FINISHED`/`RUN_ERROR` 是**必发边界**；STEP 事件可选可多次。
- **不存在**旧版报告所称 `awaitingUserMessage/awaitingAgentMessage/awaitingActionMessage/closed` 会话状态机；
  客户端侧的"等待用户输入"由 `RUN_FINISHED { outcome: interrupt }` 表达。

### 4.3 Interrupt（人机协同审批，取代旧版"ActionMessage"概念）

agent 需要用户审批/补充输入时，**终止当前 run** 并声明中断：

```typescript
RUN_FINISHED { threadId, runId, outcome: { type: "interrupt", interrupts: [{
  id: string,              // 跨中断/恢复/幂等/审计的关联键
  reason: string,          // 核心值: "tool_call" | "input_required" | "confirmation"；可扩展为 "<framework>:<name>"
  message?: string,        // 人类可读提示（通用 UI 兜底内容）
  toolCallId?: string,     // 绑定到之前的 TOOL_CALL_* 序列
  responseSchema?: JsonSchema,  // 期望 resume.payload 的 JSON Schema
  expiresAt?: string,      // ISO-8601 TTL，过期 resume 触发 RUN_ERROR
  metadata?: Record<string, any>,
}]}}
```

客户端在**新 run** 的 `RunAgentInput.resume` 中回复：

```typescript
resume: [{ interruptId: string, status: "resolved" | "cancelled", payload?: any }]
```

契约规则（要点）：同 thread 恢复；一次 resume 必须覆盖全部 open interrupt；幂等可重放；
payload 按 responseSchema 校验；中断前必须先发 `STATE_SNAPSHOT` / `MESSAGES_SNAPSHOT`。
工具审批的完整审计链跨两个 run：`TOOL_CALL_ARGS`（agent 提案）→ `resume.payload`（用户决定/编辑）→
`TOOL_CALL_RESULT`（实际执行结果，恢复后的 run **不重发** TOOL_CALL_START/ARGS/END）。

### 4.4 前端工具

`RunAgentInput.tools` 允许前端向 agent 注册"运行在浏览器里的工具"（操作页面、读本地上下文），
agent 可反向调用前端能力——"代理与界面的边界被打通"。

---

## 五、传输与中间件

| 传输 | 说明 |
|------|------|
| SSE | 默认（`text/event-stream`），文本可调试 |
| WebSocket / webhook | 官方支持 |
| protobuf | 官方 `@ag-ui/proto` 提供高性能二进制编码（长度前缀 4 字节），生产环境吞吐敏感场景 |

- 官方参考 HTTP 实现：POST `/` 接收 `RunAgentInput`，响应为事件流（无 `/awp` 路径）。
- 官方中间件包：`@ag-ui/mcp-middleware`（MCP 握手）、`@ag-ui/a2a-middleware`（A2A 握手）、
  `@ag-ui/mcp-apps-middleware`；`event-throttle-middleware`（事件节流）仅仓库 middlewares/ 源码，npm 未发布。
- 中间件机制：`agent.use(logging, auth, filter, ...)` 链式变换/过滤事件流，横切关注点不入 agent 内核。

---

## 六、SDK 与生态

### 6.1 官方 SDK

| 语言 | 包名 | 状态 |
|------|------|------|
| TypeScript | `@ag-ui/core` / `@ag-ui/client` / `@ag-ui/encoder` / `@ag-ui/proto` | 官方维护；当前 stable 0.0.57（2026-06-12），无 1.0 |
| Python | `ag-ui-protocol`（PyPI，0.1.19） | 官方维护；`ag_ui.core` / `ag_ui.encoder`（EventEncoder） |
| Rust | `ag-ui-core` / `ag-ui-client`（crates.io，0.1.0，2025-08-12 发布） | **官方仓库 sdks/community/rust**：类型/事件 + Agent trait / HttpAgent / subscriber 系统 |
| 其他 | dart / dotnet / go / java / kotlin / ruby | 官方 docs/sdk/ 有文档（部分为社区贡献） |

### 6.2 框架集成（官方仓库 integrations/ 目录）

LangGraph、CrewAI、Mastra、AG2、Agno、LlamaIndex、LangChain、Langroid、Pydantic AI、
Microsoft Agent Framework、Google ADK（adk-middleware）、AWS Strands、Claude Agent SDK /
Claude Managed Agents、WatsonX、Vercel AI SDK（integrations/vercel-ai-sdk，npm 包未发布）等。

- **Pydantic AI** 原生支持：`agent.to_ag_ui()` 一行导出 ASGI 应用。
- **AWS Bedrock AgentCore Runtime** 于 2026-03 加入 AG-UI 支持（与 MCP、A2A 同等待遇），
  被视为协议进入企业级 runtime 的标志。
- 客户端侧：CopilotKit 是最完整参考实现（React 组件族）；官方 AG-UI Dojo（dojo.ag-ui.com）提供可运行示例。

### 6.3 Rust 生态（第三方）

| crate | 版本 | 说明 |
|-------|------|------|
| `ag-ui-rs` | 0.3.1 | Server 端 AG-UI 原语 |
| `tirea-protocol-ag-ui` | 0.5.0 | Tirea 框架的协议事件编码与历史适配 |
| `ag-ui-protocol` / `ag-ui-server` | 0.1.0 | 数据类型 / server 运行时（agent trait、SSE 编码） |
| `syncable-ag-ui-*` | 0.2.1 | client/server/core 三件套 |

### 6.4 版本沿革

| 时点 | 事实 |
|------|------|
| 2025-04-30 | `@ag-ui/core` 首发 0.0.27（已含 16 事件 + role 消息模型） |
| 2025-05-07 | 官方仓库创建（ag-ui-protocol org 2025-04-30 建） |
| 2025-05 | 正式开源发布（CopilotKit 宣布） |
| 2025-08-12 | 官方 Rust SDK（ag-ui-core/ag-ui-client 0.1.0）发布 |
| 2025 下半年 | THINKING_* → REASONING_* 演进；TOOL_CALL_RESULT、CHUNK 便捷事件、ACTIVITY_* 加入 |
| 2026-02 ~ 03 | 多模态输入（image/audio/video/document）加入；AWS Bedrock AgentCore 支持 |
| 2026-06 | stable 0.0.57；日期化 release tag（release/2026-08-07 最新） |
| 2026-07 | interrupt-aware run 生命周期（outcome/resume）成型；0.1.x canary 开始 |

版本语义：协议仍处 0.x 快速演进期（无 1.0），事件类型持续增补、存在版本间迁移成本。

---

## 七、与 MAS-Rust 现有流式输出的对比

### 7.1 现有实现现状（代码事实，高置信度）

- 事件模型：`AgentStreamEvent`（src/shared/schema/stream.rs）——流级 `StreamStart/StreamEnd/StreamError` +
  三组 start/delta/end 生命周期（`Text*` / `Reason*` / `Tool*`），每组共享 `message_id`。
- 传输信封：`StreamEventEnvelope` 扁平 JSON（type + 事件字段 + conversation_id / session_id / turn / sequence / timestamp）。
- 通道：redis pub/sub，channel 名 `agent:stream:{conversation_id}`（src/shared/redis/publisher.rs，PUBLISH 5s 超时）。
- 生产端：`GenaiProvider::do_chat_stream`（src/agent/provider/core.rs）把 genai `ChatStreamEvent` 翻译为语义事件经 `StreamEventSink` 发布；emit 失败仅 warn。
- 消费端：CLI REPL `StreamRenderer`（src/cli/repl.rs）订阅 redis，纯函数 `render_stream_event` 渲染 ANSI 文本；web-panel 仍是 Vue 脚手架，无真实前端消费端。
- 契约：spec/agent-contract.md 已固化以上全部行为。

### 7.2 逐项映射（关键结论：近乎 1:1）

| MAS 现有事件 | AG-UI 事件 | 差距 |
|--------------|------------|------|
| `StreamStart` | `RUN_STARTED { threadId, runId }` | 需引入 threadId/runId 命名 |
| `TextStart { message_id }` | `TEXT_MESSAGE_START { messageId, role: "assistant" }` | **对齐** |
| `TextDelta { message_id, delta }` | `TEXT_MESSAGE_CONTENT { messageId, delta }` | **对齐** |
| `TextEnd { message_id, whole }` | `TEXT_MESSAGE_END { messageId }` | whole 可丢弃（协议无 whole，客户端自行聚合） |
| `ReasonStart/Delta/End` | `REASONING_MESSAGE_START/CONTENT/END` | **对齐**（需加 role: "reasoning"） |
| `ToolStart { message_id, tool_name }` | `TOOL_CALL_START { toolCallId, toolCallName }` | **对齐**（message_id 即 tool_call_id） |
| `ToolDelta { message_id, delta }` | `TOOL_CALL_ARGS { toolCallId, delta }` | **对齐**（同为 JSON 片段流） |
| `ToolEnd { message_id }` | `TOOL_CALL_END { toolCallId }` | **对齐** |
| `StreamEnd { stop_reason }` | `RUN_FINISHED { threadId, runId, outcome: success }` | stop_reason 需另挂（CUSTOM 或 result） |
| `StreamError { error }` | `RUN_ERROR { message }`（threadId/runId 可作扩展字段） | **对齐** |
| envelope: conversation_id | `threadId`（字符串化） | 重命名 |
| envelope: session_id | 无对应 | 可进扩展字段 |
| envelope: turn | `runId` 链 + `parentRunId` | 协议原生血缘取代 turn 序号 |
| envelope: sequence / timestamp | BaseEvent 扩展字段 / `timestamp` | passthrough 允许 |
| —（无） | Interrupt（审批/输入请求） | **缺失**：Phase 2 |
| —（无） | `TOOL_CALL_RESULT`（执行结果） | 缺失：Phase 2 |
| —（无） | `MESSAGES_SNAPSHOT` / `STATE_SNAPSHOT` | 缺失：Phase 2（断线/迟到订阅重同步） |
| —（无） | `ACTIVITY_*` / `CUSTOM` / `RAW` | 缺失：成本/用量等展示可走 CUSTOM 或 ACTIVITY |

### 7.3 核心差距结论

1. **结构层面**：MAS 现有"start/delta/end 生命周期事件流"与 AG-UI "三段式事件流"**高度同构**，
   映射近乎 1:1——不需要"part 聚合模型"，改造主要是**字段重命名 + 信封换格式**。
2. **缺失语义**：`TOOL_CALL_RESULT`（工具执行结果）、Interrupt（审批/输入请求）、
   `MESSAGES_SNAPSHOT`（会话历史快照）为后续 phase。
3. **传输层面**：redis pub/sub 载荷换为 AG-UI 事件 JSON；AG-UI schema 宽松（passthrough），
   conversation_id/turn/sequence 等可安全保留为扩展字段，兼容不破坏。
4. **状态语义**：MAS 无 run 概念，需要 sink 在 StreamStart 分配 runId、维护 parentRunId 链。

---

## 八、改造评估与结论

| 维度 | 评估 |
|------|------|
| 收益 | 事件模型同构、改造量小；web-panel/gateway 可对接官方 TS/Python/Rust SDK 与 CopilotKit 组件生态；工具审批（Interrupt）、推理加密（REASONING_ENCRYPTED_VALUE）、会话快照等能力留好协议位 |
| 成本 | sink 翻译层（事件 → AG-UI 字段重映射 + runId 维护）、CLI 渲染器适配、契约文档更新；**LoopEngine 主循环与 Provider 无需改动**（sink 接口不变） |
| 风险 | 协议仍 0.x 快速演进（无 1.0，事件类型持续增补）；治理中立性弱于 MCP/A2A；wire 格式属契约级变更，需更新 spec/agent-contract.md 与 ADR |

**结论：值得改造，且比旧版方案更简单**——保留 redis pub/sub 通道与 `StreamEventSink` 接口，
仅将载荷替换为 AG-UI 事件 JSON（字段级映射见设计文档）；
Interrupt 审批、TOOL_CALL_RESULT、MESSAGES_SNAPSHOT 作为第二阶段（需引入双向通道与 LoopEngine 暂停/恢复，单独决策）。

---

## 九、关键事实核对清单（已核验，2026-08-07）

1. ✅ 官方仓库：`github.com/ag-ui-protocol/ag-ui`（旧路径 `agent-ai/agent-ui` 已 404，勿引用）。
2. ✅ 协议模型：role 判别消息 + 事件流；**不存在** parts/streamState/UserMessage/AgentMessage/ActionMessage 模型。
3. ✅ 原始 16 事件五分类；现约 30 个事件类型（含 REASONING_*、ACTIVITY_*、CHUNK、TOOL_CALL_RESULT）。
4. ✅ 运行模型：`RunAgentInput { threadId, runId, parentRunId?, state, messages, tools, context, forwardedProps, resume? }`；
   生命周期 `RUN_STARTED → RUN_FINISHED/RUN_ERROR`；无官方会话状态机。
5. ✅ Interrupt：`RUN_FINISHED.outcome.interrupts[]` + `resume[]`；reason 核心值 tool_call/input_required/confirmation。
6. ✅ 官方 SDK：TS（@ag-ui/core/client/encoder/proto）、Python（ag-ui-protocol）、**Rust（ag-ui-core/ag-ui-client）**。
7. ✅ 版本：npm 0.0.27（2025-04-30）→ 0.0.57 stable（2026-06-12）；无 1.0；日期化 release。
8. ✅ 生态：LangGraph/CrewAI/Mastra/Pydantic AI/AG2/... 官方集成；AWS Bedrock AgentCore 2026-03 支持；
   ThoughtWorks Radar 收录；CopilotKit A 轮 2050 万美元（2026-05）。
9. ✅ 相邻协议：MCP（Anthropic）、A2A（Google，Linux Foundation）、A2UI（Google 2026-07 v0.9，生成式 UI，互补非竞争）、
   Open-JSON-UI（OpenAI）、MCP-UI（Microsoft+Shopify）。

---

## 十、旧版报告勘误表（2026-08-07 核验）

| # | 旧版结论 | 核验结果 |
|---|----------|----------|
| 1 | 官方仓库 `agent-ai/agent-ui` | 已迁移为 `ag-ui-protocol/ag-ui`，旧路径 404 |
| 2 | "agent.ai 发起" | 未获证实；官方口径为 **CopilotKit** 发起并主导治理 |
| 3 | 三种消息 UserMessage/AgentMessage/ActionMessage | 不存在该三分类模型；为 role 判别消息（user/assistant/system/tool/developer/activity/reasoning），其中 UserMessage/AssistantMessage 等 7 个类型名官方存在 |
| 4 | 消息含 parts（text/reasoning/toolCall/toolInvocation/image/code/table/data/file/custom） | 无 parts 概念；能力由**事件**表达（TEXT_MESSAGE_* / TOOL_CALL_* / REASONING_* / ACTIVITY_*） |
| 5 | 顶层 messageId/parentMessageId/sessionId 通用字段 | 无；线程/运行标识为 `threadId`/`runId`/`parentRunId`（事件字段），消息用 `id` |
| 6 | streamId + streamState("streaming"/"completed") + `*-delta` 事件 | 不存在；流式即三段式事件（START/CONTENT/END），`CONTENT` 事件带 `delta` |
| 7 | toolInvocation part（state: pending/running/success/error） | 无；工具执行结果为 `TOOL_CALL_RESULT` 事件 |
| 8 | reasoning.signature（推理签名防伪造） | 无 signature；为 `REASONING_ENCRYPTED_VALUE`（加密推理项，灵感来自 OpenAI ZTR / Gemini Thought Signatures） |
| 9 | ActionMessage 权限审批 | 由 **Interrupt** 机制取代（RUN_FINISHED outcome + resume） |
| 10 | 会话状态机 awaitingUserMessage/awaitingAgentMessage/awaitingActionMessage/closed | 官方无此状态机；为 run 生命周期 + interrupt outcome |
| 11 | 官方 Rust SDK 未见 | **官方 Rust SDK 存在**（ag-ui-core/ag-ui-client，2025-08-12，crates.io） |
| 12 | Vercel AI SDK v6 支持输出 AG-UI | 官方提供适配集成 `@ag-ui/vercel-ai-sdk` 0.0.2（非 AI SDK 原生） |
| 13 | 版本沿革 v0.1.0（2025-04）→ v0.2.x | npm 为 0.0.x 连续演进（0.0.27 首发 → 0.0.57 stable），无 v0.1/v0.2 语义版本 |

---

## 参考资料

**官方（高置信度，本次调研主依据）**
- [AG-UI 官方仓库 ag-ui-protocol/ag-ui](https://github.com/ag-ui-protocol/ag-ui)（docs/ 下即官方 spec：messages/events/state/tools/interrupts/reasoning/capabilities）
- [AG-UI 官方文档站 docs.ag-ui.com](https://docs.ag-ui.com/)
- [官方协议消息模型（docs/concepts/messages.mdx）](https://github.com/ag-ui-protocol/ag-ui/blob/main/docs/concepts/messages.mdx)
- [官方事件模型（docs/concepts/events.mdx）](https://github.com/ag-ui-protocol/ag-ui/blob/main/docs/concepts/events.mdx)
- [官方中断机制（docs/concepts/interrupts.mdx）](https://github.com/ag-ui-protocol/ag-ui/blob/main/docs/concepts/interrupts.mdx)
- [官方协议栈对比（docs/agentic-protocols.mdx）](https://github.com/ag-ui-protocol/ag-ui/blob/main/docs/agentic-protocols.mdx)
- [官方生成式 UI 关系（docs/concepts/generative-ui-specs.mdx）](https://github.com/ag-ui-protocol/ag-ui/blob/main/docs/concepts/generative-ui-specs.mdx)
- [npm @ag-ui/core 版本历史](https://www.npmjs.com/package/@ag-ui/core)
- [PyPI ag-ui-protocol](https://pypi.org/project/ag-ui-protocol/)
- [crates.io ag-ui-core / ag-ui-client](https://crates.io/crates/ag-ui-core)

**第三方解读与报道**
- [AG-UI 协议详解：Agent 与用户之间缺失的那一层（CSDN，2026-08-06，含协议栈/事件/生态/落地全景）](https://m.blog.csdn.net/monsion/article/details/162881533)
- [AG-UI 协议：AI agent 前端集成的「免痛神器」（华为云社区，2025-12）](https://bbs.huaweicloud.com/blogs/470739)
- [AG-UI 协议（腾讯云 CloudBase 文档）](https://docs.cloudbase.net/ai/agent-development/protocol)
- [ThoughtWorks Technology Radar：AG-UI Protocol](https://www.thoughtworks.com/cn/radar/platforms/ag-ui-protocol)
- [CopilotKit 获 2700 万美元融资，AG-UI 被谷歌微软采纳（头条）](https://m.toutiao.com/a7637458726609273380/)
- [大模型智能体协议"三部曲"：MCP、A2A、AG-UI（知乎）](https://zhuanlan.zhihu.com/p/1965430807335243961)
- [Top 5 AI Agent Protocols to Know in 2026（agentailor）](https://blog.agentailor.com/posts/top-ai-agent-protocols-2026)
