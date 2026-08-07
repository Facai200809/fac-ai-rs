# 步骤 4：行为契约同步（spec/agent-contract.md）

> 文件：`spec/agent-contract.md`
> 依赖：[步骤 1](./01-agui-wire-types.md)、[步骤 2](./02-sink-translation.md)、[步骤 3](./03-cli-consumer.md)（wire 格式定稿）

---

## 目标

将 `spec/agent-contract.md` §6 Provider 适配的流式事件章节更新为 AG-UI wire 契约：
wire 格式是 agent 与消费端的**共享契约**，必须与代码同步（`rules/coding-rule.md` §12）。
本步骤仅改文档，不写代码。

---

## 修改清单

### 4.1 保留不动的内容

| 章节 | 内容 | 理由 |
|------|------|------|
| §6 StreamEventSink trait 表 | `emit(event)` / `set_coord(batch, turn)` | 接口零改动 |
| §6 流式事件类型（AgentStreamEvent）表 | 内部语义事件 start/delta/end 生命周期 | 内部契约不变，Provider 生产端零改动 |
| §6 `message_id` 规则 | text/reason 用 UUID，tool 用 tool_call_id | 不变 |
| §6 Redis pub/sub channel 命名 | `agent:stream:{conversation_id}` | 通道不变 |
| §6 emit 失败仅 warn | 不中断 loop | 不变 |

### 4.2 需要修改的内容

**修改点 1：§6 "Redis pub/sub channel 命名" 段的载荷描述**

原文：

> 事件经 `StreamEventEnvelope` 包装（附加 conversation_id / session_id / **batch** / turn / sequence / timestamp）后序列化为扁平 JSON 发布；`batch` 为当前批次（1 起，0 = 尚无输入），`turn` 为 batch 内相对轮次。

改为（示意，以最终措辞为准）：

> 事件经 `RedisStreamSink` 翻译为 **AG-UI wire 事件**（`AguiEnvelope`：AG-UI 事件 + 扩展字段 sequence / sessionId / turn）后序列化为扁平 JSON 发布，一条 PUBLISH = 一个 AG-UI 事件 JSON。
> `sequence` 为全局递增序号（redis 乱序兜底排序）；`sessionId` 为运行时 session ID；`turn` 为 batch 内相对轮次（ADR-006 坐标）。
> `batch` 不再出现在 wire 载荷中（内部坐标，CLI 消费端不依赖）。

**修改点 2：§6 新增小节 "AG-UI wire 事件映射"**

| 内部事件 | AG-UI 事件 | 处理说明 |
|----------|------------|----------|
| `StreamStart` | `RUN_STARTED { threadId, runId, parentRunId? }` | threadId = conversation_id 十进制串；runId = `run_{uuid}`，每轮一个 run；parentRunId = 上一轮 runId |
| `TextStart { message_id, meta }` | `TEXT_MESSAGE_START { messageId, role: "assistant" }` | meta 丢弃（当前恒 None） |
| `TextDelta { message_id, delta }` | `TEXT_MESSAGE_CONTENT { messageId, delta }` | delta 原样 |
| `TextEnd { message_id, whole }` | `TEXT_MESSAGE_END { messageId }` | whole 不发布（客户端自聚合） |
| `ReasonStart { message_id }` | `REASONING_MESSAGE_START { messageId, role: "reasoning" }` | role 固定 |
| `ReasonDelta { message_id, delta }` | `REASONING_MESSAGE_CONTENT { messageId, delta }` | delta 原样 |
| `ReasonEnd { message_id }` | `REASONING_MESSAGE_END { messageId }` | — |
| `ToolStart { message_id, tool_name }` | `TOOL_CALL_START { toolCallId, toolCallName }` | toolCallId = message_id |
| `ToolDelta { message_id, delta }` | `TOOL_CALL_ARGS { toolCallId, delta }` | JSON 片段原样，不聚合 |
| `ToolEnd { message_id }` | `TOOL_CALL_END { toolCallId }` | — |
| `StreamEnd { stop_reason }` | `RUN_FINISHED { threadId, runId, outcome: { type: "success" }, stopReason? }` | stopReason 为扩展字段（官方 result 可承载，MAS 保留原名） |
| `StreamError { error }` | `RUN_ERROR { message, code? }` | 官方 schema 无 threadId/runId；发布后 run 状态清空 |

**契约规则（新增）**：

- `RUN_STARTED` 与 `RUN_FINISHED` / `RUN_ERROR` 是每轮必发边界；`RUN_ERROR` 后本轮不再有更多事件。
- run 状态仅存在于 sink 内存（`Mutex<Option<RunState>>`）：`StreamStart` 重建、`StreamError` 清空、`StreamEnd` 保留供下轮血缘；进程崩溃后下轮自然重建（redis 无状态）。
- wire 载荷含自定义扩展字段（sequence / sessionId / turn / stopReason），AG-UI `BaseEventSchema` 为 `passthrough`，官方 SDK 宽松兼容。
- 事件 type 使用非弃用事件（REASONING_* 而非 THINKING_*）。

### 4.3 明确不更新的内容

- `api-contract.md` / `database-contract.md` / `auth-contract.md` / `migration-contract.md`：无行为变化。
- §6 成本计算、StopReason、§1~§5、§7~§11：不涉及。

---

## 调用关系

```
spec/agent-contract.md §6
   ├─ 保留：StreamEventSink trait / AgentStreamEvent 内部事件 / channel 命名
   └─ 更新：载荷描述 + 新增 AG-UI wire 事件映射表 + 契约规则
                    │
                    ▼
        mas-selfcheck 契约同步检查（确定性缺失自动修补 / WARN 提示）
```

---

## 设计要点

1. **为什么 wire 契约只描述"内部事件 → AG-UI 事件"映射而不描述序列化细节**：序列化形状由 `shared/schema/agui.rs` 的 serde 定义决定（步骤 1 单测锁定），契约层只需锁定**语义映射**与**必发边界**，避免文档与代码双重维护漂移。
2. **为什么 `batch` 从 wire 移除**：设计文档 §3.2 扩展字段仅列 sequence / sessionId / turn；batch 是内部坐标（ADR-006 用于消息裁剪与预算），消费端（CLI 渲染）不依赖，wire 精简。
3. **为什么保留 `sessionId` / `turn` 为扩展字段**：兼容旧消费端排障（tracing 关联），且 AG-UI passthrough 允许自定义扩展字段，不破坏官方 schema 匹配。
4. **`RUN_ERROR` 无 threadId/runId 的表述必须准确**：官方 schema 修正后（核验 2026-08-07），契约不得沿用旧版错误字段；若未来需要可走扩展字段，但本期不加。
5. **本步骤经 `/mas-contract` 方法论执行**：变更属于"有行为变化且有明确依据（设计文档决策）"，直接更新对应 spec；更新后运行 `mas-selfcheck` 验证契约同步检查通过。

---

## 验收

- `mas-selfcheck`（`bash .agents/skills/mas-selfcheck/scripts/selfcheck.sh --fast`）契约同步检查通过（无 WARN / 无未登记缺失）。
- `spec/agent-contract.md` §6 中不再出现 `StreamEventEnvelope` 作为线上载荷的描述（内部类型说明除外）。
- 映射表与步骤 2 代码实现逐行一致（12 行映射 + 3 条契约规则）。
