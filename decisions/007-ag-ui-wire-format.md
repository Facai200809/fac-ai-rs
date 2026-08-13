# ADR-007：流式输出切换 AG-UI wire 格式

> **状态**：Accepted
> **日期**：2026-08-07
> **关联决策**：ADR-002（上下文管理挂点）、ADR-004（web-panel 前端管线）、ADR-006（批次轮次计数）

---

## 背景与问题

- MAS 流式输出使用自有 `StreamEventEnvelope` 载荷格式（`shared/schema/stream.rs`），
  事件模型（start/delta/end 生命周期）与 AG-UI 协议**近乎 1:1 同构**，但 wire 格式非标准，
  web-panel / gateway 无法直接对接官方 SDK 与 CopilotKit 组件生态。
- 旧版调研（网络受限、字段未核验）曾按"parts 消息聚合模型"理解 AG-UI，据此设计了
  "AgentMessage + parts + delta 事件"的混合改造方案；2026-08-07 重新核验官方 spec 后确认
  **AG-UI 是事件流协议（无 parts 概念）**，旧方案的前提不成立，需重新决策。
- 触发场景：web-panel（Vue 脚手架）与 gateway 需要消费流式事件，wire 格式标准化是前置条件。

## 决策

将 redis 通道 `agent:stream:{conversation_id}` 上的流式载荷从自有 `StreamEventEnvelope`
切换为 **AG-UI 事件 JSON**（官方协议格式）：

- 保留 `StreamEventSink` trait 接口、`LlmProvider::chat_stream` 签名、LoopEngine 主循环、redis 通道名——全部零改动；
- 在 `RedisStreamSink` 边界做 AG-UI 编码：内部语义事件（`AgentStreamEvent`）→ AG-UI 事件，仅维护 runId / parentRunId 两个字段；
- 载荷为 AG-UI 事件 + 扩展字段（sequence / sessionId / turn，协议 `passthrough` 宽松兼容）；
- 同步更新 `spec/agent-contract.md` §6 契约。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A：载荷切换为 AG-UI 事件 JSON | 事件模型 1:1 同构、改造量小（schema + sink 翻译 + CLI 适配）；web-panel/gateway 可对接官方 SDK 与 CopilotKit 生态；Interrupt 等能力留好协议位 | wire 属契约级变更；协议仍 0.x 快速演进 | **采纳** |
| B：保留自研 StreamEventEnvelope 格式 | 零改动、零风险 | 非标准格式，消费端生态无法复用；未来仍需迁移 | 放弃 |
| C：parts 消息聚合模型（旧版方案方向） | 消息树结构表达力强 | 官方无 parts 概念（核验证伪）；需聚合状态与 JSON 拼接解析，改造量远大于 A | 放弃 |

## 理由

1. **事件模型同构是决定性因素**：官方事件与 MAS 现有 `AgentStreamEvent` 的 start/delta/end 三段式逐字段对应
   （核验 2026-08-07），改造收敛为"字段重命名 + 信封换格式"，无需 part 聚合负担。
2. **接口不动、载荷换格式的边界最干净**：Provider 只产语义事件，sink 负责协议编码，
   LoopEngine 与 Provider 生产端零改动，回归风险最小。
3. **协议位预留**：Interrupt 审批（对应 MAS 挂起语义）、TOOL_CALL_RESULT、MESSAGES_SNAPSHOT 等
   为 Phase 2 留好标准表达，未来双向通道改造不必再换 wire 格式。
4. **依赖最小化**：不需要引入 AG-UI 官方 Rust SDK（仍处 0.1 早期），仅按其 wire 格式定义自有 DTO 类型，
   避免外部依赖演进风险；`uuid` 等依赖已在项目内。

## 正面后果

- wire 格式标准化，web-panel / gateway 可直接对接 AG-UI 官方 TS/Python/Rust SDK 与 CopilotKit 组件生态。
- 事件模型同构使改造量小：一个 schema 文件 + sink 翻译层 + CLI 渲染适配，无聚合状态、无 JSON 拼接解析。
- 终端用户体验不变（渲染映射逐字符一致），纯内存模式（NoopSink）路径零改动。

## 负面后果与缓解

- **wire 格式属契约级变更**：旧载荷不再被解析（消费端仅 CLI，同仓库同步改，无外部依赖；不做双写兼容）。
  缓解：契约同步 `spec/agent-contract.md` §6 与本 ADR 建档。
- **AG-UI 协议 0.x 快速演进**（无 1.0，事件类型持续增补，如 THINKING_* → REASONING_* 迁移）。
  缓解：只选非弃用事件（REASONING_*）；wire 类型集中在 `shared/schema/agui.rs` 单点修改。
- **治理中立性弱于 MCP / A2A**（仍由 CopilotKit 主导）。
  缓解：本期仅取 wire 格式，不绑定官方 SDK 依赖，迁移成本可控。
- **redis 不保证事件顺序**。缓解：`sequence` 扩展字段兜底排序；AG-UI 事件自带 messageId/runId 语义归属。

**Phase 2 范围**（总纲：`docs/design/ag-ui-phase2-总纲设计.md`，2026-08-09 修订）：
- **纳入 Phase 2（4 项）**：Interrupt/Resume（人机协同审批）、TOOL_CALL_RESULT（工具结果推送）、STATE_SNAPSHOT/DELTA（状态同步）、MESSAGES_SNAPSHOT（消息快照）
- **明确不做（11 个事件变体 + protobuf 出口）**：STEP_*、CHUNK 便捷事件、REASONING_START/END、REASONING_ENCRYPTED_VALUE、ACTIVITY_*、META_EVENT、protobuf 出口——不做理由见总纲 §五
- **CUSTOM 事件修订（2026-08-13）**：此前的「CUSTOM 不做」指 AG-UI 官方 `CUSTOM` 事件类型（`name` + `value`），项目选择用 `RAW` 事件承载自定义扩展。内部的 `AgentStreamEvent::Custom` 变体翻译为 `RAW`（`source` + `event`），一直是活跃通道（ArtifactSink 使用）。ADR-023 将 Custom 变体从 artifact 专用通用化为多 source 通道（`source` 字段可变），标题更新等非 artifact 场景也可复用。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-07 | 初次建档：流式输出载荷切换 AG-UI 事件 JSON（核验官方 spec 后取代旧 parts 方案方向） |
| 2026-08-09 | Phase 2 范围明确：4 项纳入（Interrupt/Resume、TOOL_CALL_RESULT、STATE_SNAPSHOT/DELTA、MESSAGES_SNAPSHOT），12 个事件变体明确不做，总纲见 `docs/design/ag-ui-phase2-总纲设计.md` |
| 2026-08-13 | CUSTOM 修订：Custom 变体从 artifact 专用通用化为多 source 通道（`source` 字段可变），不再列入「不做」清单 |
