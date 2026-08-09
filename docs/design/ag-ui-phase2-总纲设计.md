# AG-UI 事件变体全览与 Phase 2 总纲设计

> **文档定位**：
> 1. **事件变体全览**（§二）—— AG-UI 协议全部事件变体的唯一参考表（实现状态 + 场景 + 不做理由）
> 2. **Phase 2 总纲**（§三~§六）—— Phase 2 待实现项的唯一索引入口
>
> **创建日期**：2026-08-09
> **依据**：`ag-ui-协议说明书.md` 全文、`ag-ui-协议调研报告.md` §7.2、ADR-007/012/013
> **协议版本**：AG-UI 0.0.57 stable（0.1.x canary 含 interrupt-aware 生命周期）

---

## 一、背景

ADR-007 完成了"自研 StreamEventEnvelope → AG-UI 事件 JSON"的一次性切换，覆盖了**当前已有事件**的格式迁移。
ADR-012 确立了"所有新增事件和接口改造必须严格遵循 AG-UI 标准协议规范"。

本文档解决两个问题：
1. 散落在 8 处文档和代码注释中的事件实现状态无集中索引——本文档 §二 作为**事件变体全览**统一管理
2. Phase 2 待实现项无总纲——本文档 §三~§六 作为**Phase 2 唯一索引入口**

---

## 二、AG-UI 事件变体全览

> 共 29 个生效事件 + 5 个废弃事件。下表按类别分组，标注每个事件的实现状态、适用场景及不做理由。

### 2.1 生命周期事件（5 个）

| # | 事件 type | wire 字段 | 适用场景 | 状态 | 不做的理由 |
|---|-----------|----------|---------|:----:|-----------|
| 1 | `RUN_STARTED` | `threadId`, `runId`, `parentRunId?`, `input?` | 标记一次 agent run 开始，分配 runId；前端初始化 UI、显示"正在思考" | ✅ 已实现 | |
| 2 | `RUN_FINISHED` | `threadId`, `runId`, `result?`, `outcome?` | 标记 run 正常结束（成功或中断）；前端关闭流、落定渲染 | ✅ 已实现（outcome=success） | interrupt 变体见 P2-01 |
| 3 | `RUN_ERROR` | `message`, `code?` | 标记 run 失败终止，此后无更多事件；前端展示错误提示 | ✅ 已实现 | |
| 4 | `STEP_STARTED` | `stepName` | 标记一个内部步骤开始（如"正在搜索"） | ⬜ 不做 | 协议定义为**可选事件**；MAS 以 turn 粒度展示进度已够用，无多步细分需求 |
| 5 | `STEP_FINISHED` | `stepName` | 标记一个内部步骤完成 | ⬜ 不做 | 同上，与 STEP_STARTED 配对 |

### 2.2 文本消息事件（4 个）

| # | 事件 type | wire 字段 | 适用场景 | 状态 | 不做的理由 |
|---|-----------|----------|---------|:----:|-----------|
| 6 | `TEXT_MESSAGE_START` | `messageId`, `role` | LLM 文本输出流开始；前端创建消息气泡 | ✅ 已实现 | role 固定 `assistant` |
| 7 | `TEXT_MESSAGE_CONTENT` | `messageId`, `delta` | token 级文本增量块；前端拼接 delta 实现打字机效果 | ✅ 已实现 | 经 delta 缓冲批量推送 |
| 8 | `TEXT_MESSAGE_END` | `messageId` | 文本消息结束；前端落定渲染 | ✅ 已实现 | |
| 9 | `TEXT_MESSAGE_CHUNK` | `messageId?`, `role?`, `delta?` | **便捷事件**：一条自动展开为 START→CONTENT→END 三条 | ⬜ 不做 | 纯语法糖，MAS 已用标准三段式 |

### 2.3 工具调用事件（5 个）

| # | 事件 type | wire 字段 | 适用场景 | 状态 | 不做的理由 |
|---|-----------|----------|---------|:----:|-----------|
| 10 | `TOOL_CALL_START` | `toolCallId`, `toolCallName`, `parentMessageId?` | agent 发起工具调用；前端显示工具卡片 | ✅ 已实现 | toolCallId = 内部 message_id |
| 11 | `TOOL_CALL_ARGS` | `toolCallId`, `delta` | 工具参数 JSON 片段增量流；前端实时预览参数 | ✅ 已实现 | JSON 片段原样转发 |
| 12 | `TOOL_CALL_END` | `toolCallId` | 工具参数传输完毕；前端落定参数展示 | ✅ 已实现 | |
| 13 | `TOOL_CALL_RESULT` | `messageId`, `toolCallId`, `content`, `role?` | **工具执行完成后**推送结果；前端展示执行输出/错误 | 🔴 **Phase 2** | 见 P2-02 |
| 14 | `TOOL_CALL_CHUNK` | `toolCallId?`, `toolCallName?`, `parentMessageId?`, `delta?` | **便捷事件**：自动展开为 START→ARGS→END | ⬜ 不做 | 纯语法糖，MAS 已用标准三段式 |

### 2.4 状态管理事件（3 个）

| # | 事件 type | wire 字段 | 适用场景 | 状态 | 不做的理由 |
|---|-----------|----------|---------|:----:|-----------|
| 15 | `STATE_SNAPSHOT` | `snapshot` | 完整状态快照；前端**替换**整个状态；用于初始同步/断线重连 | 🟡 **Phase 2** | 见 P2-03 |
| 16 | `STATE_DELTA` | `delta`（RFC 6902 JSON Patch） | 增量状态更新；频繁状态变更的高效同步 | 🟡 **Phase 2** | 见 P2-03 |
| 17 | `MESSAGES_SNAPSHOT` | `messages` | 完整对话历史快照；初始化聊天记录/连接中断后重同步 | 🟡 **Phase 2** | 见 P2-04 |

### 2.5 推理事件（7 个）

| # | 事件 type | wire 字段 | 适用场景 | 状态 | 不做的理由 |
|---|-----------|----------|---------|:----:|-----------|
| 18 | `REASONING_START` | `messageId` | 推理过程外层开始标记 | ⬜ 不做 | **可选外层包装**；内层 REASONING_MESSAGE_* 已完整表达推理流 |
| 19 | `REASONING_MESSAGE_START` | `messageId`, `role` | 推理消息流开始；前端创建推理气泡 | ✅ 已实现 | role 固定 `reasoning` |
| 20 | `REASONING_MESSAGE_CONTENT` | `messageId`, `delta` | token 级推理增量块；前端实时展示思考链 | ✅ 已实现 | |
| 21 | `REASONING_MESSAGE_END` | `messageId` | 推理消息结束；前端落定渲染 | ✅ 已实现 | |
| 22 | `REASONING_MESSAGE_CHUNK` | `messageId?`, `delta?` | **便捷事件**：自动展开 START→CONTENT→END | ⬜ 不做 | 纯语法糖 |
| 23 | `REASONING_END` | `messageId` | 推理过程外层结束标记 | ⬜ 不做 | 同 REASONING_START，可选外层包装 |
| 24 | `REASONING_ENCRYPTED_VALUE` | `subtype`, `entityId`, `encryptedValue` | 加密推理链项；配合 ZDR/Thought Signatures 场景 | ⬜ 不做 | 当前无 ZDR 需求；需 Provider 支持+解密回调机制，复杂度高 |

### 2.6 活动事件（2 个）

| # | 事件 type | wire 字段 | 适用场景 | 状态 | 不做的理由 |
|---|-----------|----------|---------|:----:|-----------|
| 25 | `ACTIVITY_SNAPSHOT` | `messageId`, `activityType`, `content`, `replace?` | 结构化进度展示（进度条/步骤清单）；**仅前端消费** | ⬜ 不做 | `ACTIVITY_*` 仍在 0.1.x canary，字段不稳定；成本/用量通过扩展字段和日志已够用 |
| 26 | `ACTIVITY_DELTA` | `messageId`, `activityType`, `patch` | 活动内容 JSON Patch 增量更新 | ⬜ 不做 | 同上 |

### 2.7 特殊事件（3 个）

| # | 事件 type | wire 字段 | 适用场景 | 状态 | 不做的理由 |
|---|-----------|----------|---------|:----:|-----------|
| 27 | `RAW` | `event`, `source?` | 透传外部系统事件（如 ArtifactSink 产物事件） | ✅ 已实现 | ADR-013 ArtifactSink 使用 |
| 28 | `CUSTOM` | `name`, `value` | 应用自定义事件 | ⬜ 不做 | MAS 的 Custom 内部事件在 sink 层直接翻译为 RAW（合并 type+payload），RAW 已覆盖此场景 |
| 29 | `META_EVENT` | `metaType`, `payload` | 独立于 agent run 的标注/信号 | ⬜ 不做 | **DRAFT 状态**，协议标注"可能变更" |

### 2.8 Interrupt（RUN_FINISHED outcome 扩展，1 个变体）

| # | 变体 | wire 字段 | 适用场景 | 状态 | 不做的理由 |
|---|------|----------|---------|:----:|-----------|
| 30 | `outcome: interrupt` | `interrupts: [{ id, reason, message?, toolCallId?, responseSchema?, expiresAt?, metadata? }]` | **人机协同**：agent 需要用户审批/补充输入时终止当前 run；用户在新 run 的 resume 中回复 | 🔴 **Phase 2** | 见 P2-01 |

### 2.9 已废弃事件（5 个，禁止使用）

| # | 废弃事件 | 替代事件 | 不做的理由 |
|---|---------|---------|-----------|
| 31 | `THINKING_START` | `REASONING_START` | 已废弃，1.0.0 移除；coding-rule.md §13.2 禁止 |
| 32 | `THINKING_END` | `REASONING_END` | 同上 |
| 33 | `THINKING_TEXT_MESSAGE_START` | `REASONING_MESSAGE_START` | 同上 |
| 34 | `THINKING_TEXT_MESSAGE_CONTENT` | `REASONING_MESSAGE_CONTENT` | 同上 |
| 35 | `THINKING_TEXT_MESSAGE_END` | `REASONING_MESSAGE_END` | 同上 |

### 2.10 统计汇总

| 分类 | ✅ 已实现 | 🔴 Phase 2 | ⬜ 不做 |
|:----:|:-------:|:----------:|:------:|
| 生命周期 | 3 | 0 | 2 |
| 文本消息 | 3 | 0 | 1 |
| 工具调用 | 3 | 1 | 1 |
| 状态管理 | 0 | 3 | 0 |
| 推理 | 3 | 0 | 4 |
| 活动 | 0 | 0 | 2 |
| 特殊 | 1 | 0 | 2 |
| Interrupt | 0 | 1 | 0 |
| **合计** | **13** | **5** | **12** |

> 另有 5 个废弃事件（禁止使用），不计入统计。

---

## 三、Phase 2 能力清单

> 低优先级项已从 Phase 2 剔除（见 §五 不做清单）。Phase 2 仅保留有明确需求驱动且优先级为中/高的能力。

| 编号 | 能力 | 优先级 | 官方协议章节 | 复杂度 | MAS 内部基础设施 |
|:----:|------|:------:|:----------:|:------:|:---------------:|
| P2-01 | **Interrupt / Resume**（人机协同审批） | 🔴 高 | §4.3 | 中 | ✅ 已就绪 |
| P2-02 | **TOOL_CALL_RESULT**（工具执行结果推送） | 🟡 中 | §5.3 | 中 | ⬜ 部分就绪 |
| P2-03 | **STATE_SNAPSHOT / STATE_DELTA**（状态同步） | 🟡 中 | §5.4 | 中 | ⬜ 未开始 |
| P2-04 | **MESSAGES_SNAPSHOT**（消息历史快照） | 🟡 中 | §5.4 | 低 | ⬜ 未开始 |

---

## 四、各能力详细设计

### P2-01 Interrupt / Resume（人机协同审批）

| 维度 | 说明 |
|------|------|
| **官方规范** | `RUN_FINISHED { outcome: { type: "interrupt", interrupts: [...] } }` 终止当前 run；客户端在新 run 的 `RunAgentInput.resume` 中回复 |
| **优先级理由** | HITL 是 agent 应用的核心交互能力；MAS 内部已完整实现挂起/恢复基础设施，仅缺 AG-UI wire 翻译层 |
| **复杂度** | 中（改动集中在事件翻译层，主循环逻辑不变） |

#### 官方 Interrupt 结构（§4.3）

```typescript
RUN_FINISHED {
  threadId, runId,
  outcome: {
    type: "interrupt",
    interrupts: [{
      id: string,              // 关联键（跨中断/恢复/幂等/审计）
      reason: string,          // "tool_call" | "input_required" | "confirmation" | "<framework>:<name>"
      message?: string,        // 人类可读提示
      toolCallId?: string,     // 绑定到之前的 TOOL_CALL_* 序列
      responseSchema?: JsonSchema,
      expiresAt?: string,      // ISO-8601 TTL
      metadata?: Record<string, any>,
    }]
  }
}

// 客户端在新 run 中回复：
resume: [{ interruptId: string, status: "resolved" | "cancelled", payload?: any }]
```

#### MAS 内部已实现的基础设施（关键发现）

```
 已实现 ✅                                    缺失 ❌
┌────────────────────────────────┐          ┌───────────────────────────┐
│ HookDecision::Suspend          │          │ AguiOutcome 只有 Success   │
│   (hook/trait.rs)              │          │   缺少 Interrupt 变体       │
│ LoopOutcome::Suspended         │          │                           │
│   (loop_engine.rs L66-72)      │          │ run() 挂起时仍发            │
│ LoopEngine.resume()            │   GAP    │   StreamEnd(end_turn)      │
│   (loop_engine.rs L358-384)    │ ◄─────► │   → RUN_FINISHED(Success)  │
│ consume_and_replay()           │          │   （语义错误！）             │
│   (loop_engine.rs L466-572)    │          │                           │
│ parse_resume_payload()         │          │ AgentStreamEvent           │
│   (worker/job.rs L138-156)     │          │   无 Suspended 变体         │
│ Gateway resume→job_type        │          │                           │
│   (chat.rs L60-64)             │          │                           │
│ RunAgentInput.resume 字段      │          │                           │
│ ResumeEntry 类型               │          │                           │
│   (agui.rs L226-237)           │          │                           │
│ DB: resume_decisions 表        │          │                           │
│ ToolResult::suspend()          │          │                           │
│   (chat.rs L96-103)            │          │                           │
│ SuspendedCall 类型             │          │                           │
│   (session.rs L40)             │          │                           │
└────────────────────────────────┘          └───────────────────────────┘
```

**结论：RESUME 流程已完全打通（Gateway → Worker → LoopEngine → DB），仅缺 SUSPEND 的 AG-UI wire 翻译。**

#### 需改动文件

| 文件 | 改动 | 说明 |
|------|------|------|
| `src/shared/schema/agui.rs` | 新增 `AguiOutcome::Interrupt` + `AguiInterrupt` | wire 类型补全 |
| `src/shared/schema/stream.rs` | 新增 `AgentStreamEvent::Suspended` | 内部事件传递挂起信息 |
| `src/agent/provider/stream_sink.rs` | `on_event` 新增 `Suspended` 分支 | 翻译为 `RUN_FINISHED { outcome: Interrupt }` |
| `src/agent/loop_engine.rs` | `run()` L295-302 补发逻辑 | 挂起时发 `Suspended` 而非 `StreamEnd` |
| `src/test/unit/agui_sink.rs` | 新增测试 | Interrupt 翻译正确性 |
| `spec/agent-contract.md` | 更新映射表 | 补充 Interrupt outcome 行 |

#### 数据流

```
SUSPEND:
  HookDecision::Suspend → LoopOutcome::Suspended
    → AgentStreamEvent::Suspended { suspended_calls }
    → RUN_FINISHED { outcome: { type: "interrupt", interrupts: [...] } }
    → SSE 关闭（前端展示审批 UI）

RESUME（已实现，无需改动）:
  POST /chat { resume: [...] }
    → job_type = "resume" → PG queue
    → parse_resume_payload() → ResumeDecision[]
    → LoopEngine.resume() → consume_and_replay() → 继续推理
```

#### 设计决策待确认

1. `AguiInterrupt.message`：从 `SuspendedCall` 的哪个字段映射（当前 `SuspendedCall` 无 message 字段，`reason` 来自 `ToolResult.content`）
2. `reason` 值：固定 `"tool_call"` 还是按工具类型区分（`confirmation` / `input_required`）
3. `responseSchema`：Phase 2 是否消费（当前 `ResumeEntry.payload` 为 `Option<serde_json::Value>`，无校验）
4. `expiresAt`：是否实现 TTL 过期机制（过期 resume 触发 `RUN_ERROR`）

---

### P2-02 TOOL_CALL_RESULT（工具执行结果推送）

| 维度 | 说明 |
|------|------|
| **官方规范** | `TOOL_CALL_RESULT { messageId, toolCallId, content, role?: "tool" }` — 工具执行完成后一次性推送结果 |
| **优先级理由** | 前端需展示工具执行结果（当前仅 CLI 有渲染，web 端不可见）；Interrupt 审计链的最后一环 |
| **复杂度** | 中（需 sink 增加工具执行回调接口，涉及 LoopEngine 工具调度路径） |

#### 官方结构

```typescript
TOOL_CALL_RESULT {
  messageId: string,    // 必选（= toolCallId，或独立 ID）
  toolCallId: string,   // 必选（关联之前的 TOOL_CALL_* 序列）
  content: string,      // 必选（执行结果，一次性完整送达）
  role?: "tool",        // 可选
}
```

#### 现状

- LoopEngine 在 `dispatch_tools()` 后将 `ToolResult` 注入上下文（`session.append`），但**不经过 sink 发布**
- sink 仅消费 Provider 流式事件（reason/text/tool delta），工具执行结果是 LoopEngine 内部逻辑
- 需要在 `dispatch_tools()` 完成后，为每个工具调用发 `AgentStreamEvent::ToolResult`

#### 需改动文件

| 文件 | 改动 |
|------|------|
| `src/shared/schema/stream.rs` | 新增 `AgentStreamEvent::ToolResult { tool_call_id, content, is_error }` |
| `src/shared/schema/agui.rs` | 新增 `AguiEvent::ToolCallResult` 变体 |
| `src/agent/provider/stream_sink.rs` | `on_event` 新增 `ToolResult` → `TOOL_CALL_RESULT` 翻译 |
| `src/agent/loop_engine.rs` | `dispatch_tools()` 后经 sink 发布每个工具结果 |

#### 设计决策待确认

1. `messageId`：复用 `toolCallId` 还是分配新 ID（官方两者均可）
2. 截断处理：`content` 是否经过 `OutputTruncator`（当前截断仅作用于注入上下文的文本，sink 发布是否也截断）
3. `is_error` 信息如何表达（官方 `TOOL_CALL_RESULT` 无 `isError` 字段，需放 `content` 内或扩展字段）

---

### P2-03 STATE_SNAPSHOT / STATE_DELTA（状态同步）

| 维度 | 说明 |
|------|------|
| **官方规范** | `STATE_SNAPSHOT { snapshot: any }`（完整替换）+ `STATE_DELTA { delta: JsonPatchOperation[] }`（RFC 6902 增量） |
| **优先级理由** | 断线重连 / 迟到订阅的状态恢复；CopilotKit 组件依赖此事件做双向状态绑定 |
| **复杂度** | 中（需定义 MAS 的"状态"语义 + JSON Patch diff 引擎） |

#### 现状

- MAS 无显式"共享状态"概念（`RunAgentInput.state` 已定义但当前不消费，仅存储到 `job.extra`）
- 需先定义状态模型（哪些字段需要双向同步：技能激活状态？上下文窗口？预算余量？）

#### 设计决策待确认

1. MAS 的"状态"语义是什么（无显式状态对象，需新定义）
2. 快照触发时机（run 开始时？每次变更时？）
3. 是否引入 `json-patch` crate（RFC 6902 diff/apply 引擎）

---

### P2-04 MESSAGES_SNAPSHOT（消息历史快照）

| 维度 | 说明 |
|------|------|
| **官方规范** | `MESSAGES_SNAPSHOT { messages: Message[] }` — 完整对话历史快照 |
| **优先级理由** | 初始化聊天记录 / 连接中断后重同步 |
| **复杂度** | 低（MAS 已有完整的消息持久化，DB → AG-UI Message 格式转换即可） |

#### 现状

- 消息持久化在 `conversation_messages` 表（完整历史）
- Gateway chat handler 仅取末条 user 消息，完整历史从 DB 加载
- 需在 SSE 连接建立时（或 RUN_STARTED 前）推送一次 `MESSAGES_SNAPSHOT`

#### 需改动文件

| 文件 | 改动 |
|------|------|
| `src/shared/schema/agui.rs` | 新增 `AguiEvent::MessagesSnapshot` 变体 |
| `src/agent/provider/stream_sink.rs` | 新增 `MessagesSnapshot` → `MESSAGES_SNAPSHOT` 翻译 |
| `src/gateway/service/sse.rs` | SSE 连接建立时查询历史消息推送快照（或 Worker run 开始时推送） |

---

## 五、不做清单（从 Phase 2 剔除 + 协议可选/草案）

> 以下事件明确不实现，若有需求变更需走 `/mas-decision` 立项后再纳入 Phase 2。

| 事件 / 能力 | 协议状态 | 不做的理由 | 重新评估条件 |
|------------|---------|-----------|-------------|
| `STEP_STARTED` / `STEP_FINISHED` | 可选 | 协议定义为可选事件；MAS 以 turn 粒度展示进度已够用 | 需要多步细分进度展示 |
| `TEXT_MESSAGE_CHUNK` | stable | 纯语法糖，自动展开三段式；MAS 已用标准三段式 | 无（标准三段式足够） |
| `TOOL_CALL_CHUNK` | stable | 同上 | 无 |
| `REASONING_MESSAGE_CHUNK` | stable | 同上 | 无 |
| `REASONING_START` / `REASONING_END` | stable | 可选外层包装；内层 REASONING_MESSAGE_* 已完整表达推理流 | 无 |
| `REASONING_ENCRYPTED_VALUE` | stable | 无 ZDR 需求；需 Provider 支持+解密回调，复杂度高 | 引入 ZDR / store:false 模型 |
| `ACTIVITY_SNAPSHOT` / `ACTIVITY_DELTA` | canary | 仍在 0.1.x canary，字段不稳定；成本/用量通过扩展字段和日志已够用 | 协议进入 stable 且有前端进度展示需求 |
| `CUSTOM` | stable | MAS 的 Custom 内部事件在 sink 层直接翻译为 RAW（合并 type+payload），RAW 已覆盖 | 无（RAW 已覆盖） |
| `META_EVENT` | **Draft** | 协议标注"可能变更"；无需求 | 协议进入 stable 且有独立标注需求 |
| protobuf 出口 | stable | 当前 SSE 已满足传输需求；protobuf 为吞吐敏感场景的可选优化 | 高并发场景需要二进制编码 |

---

## 六、优先级排序与建议实施顺序

```
P2-01 Interrupt/Resume ──────────── 第一优先（HITL 核心，基础设施已就绪）
  ↓ 依赖
P2-02 TOOL_CALL_RESULT ─────────── 第二（Interrupt 审计链闭环 + 前端工具可见性）
  ↓
P2-04 MESSAGES_SNAPSHOT ────────── 第三（断线重连基础，复杂度低）
  ↓
P2-03 STATE_SNAPSHOT/DELTA ─────── 第四（需先定义状态语义）
```

---

## 七、协议演进风险

| 风险 | 说明 | 对策 |
|------|------|------|
| 0.x 快速演进 | 无 1.0，事件类型持续增补 | 仅选 stable 事件实现；canary 事件（`ACTIVITY_*`）不纳入 |
| Interrupt schema 变动 | 0.1.x canary 才正式成型 interrupt-aware 生命周期 | 参考 canary 文档但以 stable 0.0.57 的 `outcome` 结构为准 |
| passthrough 宽松匹配 | 自定义扩展字段安全（`sequence` / `sessionId` / `turn` / `stopReason`） | 已验证不破坏官方 SDK |

---

## 八、文档维护规则

1. 本文档是 AG-UI 事件变体与 Phase 2 能力的**唯一索引入口**
2. 新增事件或状态变更时**必须**同步更新 §二（事件变体全览）
3. 某项 Phase 2 能力独立立项（`/mas-plan`）后，在对应条目追加 `→ 已拆分：docs/plans/XX-xxx/`
4. 某项能力实现完成后，状态改为 ✅ 并链接到实现 PR / commit
5. ADR-007 / ADR-012 中的"Phase 2"引用应指向本文档

---

## 附录：Phase 1 已实现事件清单（对照参考）

| AG-UI 事件 | 实现位置 | 状态 |
|------------|---------|:----:|
| `RUN_STARTED` | `agui.rs::AguiEvent::RunStarted` | ✅ |
| `RUN_FINISHED`（outcome=success） | `agui.rs::AguiEvent::RunFinished` | ✅ |
| `RUN_ERROR` | `agui.rs::AguiEvent::RunError` | ✅ |
| `TEXT_MESSAGE_START/CONTENT/END` | `agui.rs::AguiEvent::TextMessage*` | ✅ |
| `REASONING_MESSAGE_START/CONTENT/END` | `agui.rs::AguiEvent::ReasoningMessage*` | ✅ |
| `TOOL_CALL_START/ARGS/END` | `agui.rs::AguiEvent::ToolCall*` | ✅ |
| `RAW`（ArtifactSink 旁路） | `agui.rs::AguiEvent::Raw` | ✅ |
