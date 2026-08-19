# ADR-030：reasoning 内嵌持久化进 assistant 消息

> **状态**：Accepted
> **日期**：2026-08-19
> **取代**：无
> **被取代**：无
> **关联决策**：ADR-012（AG-UI 协议合规）、ADR-013/ADR-028（消息 content 扩展）

---

## 背景与问题

- 前端 UI 需要展示 agent 的历史 reasoning（推理过程）。
- 现状 stream 阶段为展示需要，reasoning 以独立 `role="reasoning"` 事件（`REASONING_MESSAGE_*`，ADR-012）推给前端，浏览器把 reasoning 缓存进 redux。
- 但当前端拉取历史 messages 做对齐/回放时，若 reasoning 未随消息一并持久化，redux 中缓存的 reasoning 会在对齐后自然被清掉，导致历史 reasoning 无法展示。
- 约束：本仓库的 reasoning 存储必须沿 `Role=Assistant` 消息内嵌（DeepSeek 多轮要求原样回传 reasoning_content，独立成行会破坏 provider 往返），且不在本仓库改动已废弃的 ag-console 前端（用户指定前端为独立项目，与本仓库无关）。

## 决策

reasoning 以 `ContentBlock::Reasoning` **内嵌**在 `Role=Assistant` 消息的 `content` 里持久化，随消息一同走 `ConversationContext::checkpoint()` 落库到 `chat_messages.content`，保证历史 messages 拉取时 reasoning 可被前端从 content 块重建。

具体约束（本就是当前实现，本决策将其契约化并补充回归覆盖）：

- 组装：`ProviderResponse::to_message()` 把 reasoning 作为 `ContentBlock::Reasoning` **插到 content 最前面**（排在 Text / ToolUse 之前，与 API 响应顺序一致）。
- 落库：`checkpoint()` 完整序列化整条 `msg.content`（reasoning 块不做截断；工具审计的截断不影响消息 content）。
- 回传：构建推理上下文时 `ContentBlock::Reasoning` 必须原样回传给 provider（DeepSeek 要求，多轮返回 400），不得从上下文剥离。
- 不触碰 ag-console / 独立前端项目：展示与还原由外部前端基于历史 content 自行处理，本仓库不承担。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| reasoning 内嵌 assistant 消息落库 | 不改消息模型/不破坏 DeepSeek 回传；历史还原天然携带 | reasoning 非顶层独立消息，前端需从 content 提取 | **采纳** |
| reasoning 独立 `role="reasoning"` 消息落库 | 与 live 流对齐，前端直接还原气泡 | 破坏 provider 往返回传（DeepSeek 需 reasoning 随 assistant 消息）；改消息模型/契约，改动大 | 放弃 |

## 理由

1. 内嵌方案不新增消息角色、不改消息模型与 DB schema，改动面最小。
2. DeepSeek thinking mode 要求 reasoning_content 随 assistant 消息原样回传，独立成行会破坏 provider 序列化往返（`provider/core.rs` 将 Assistant 消息内的 `ContentBlock::Reasoning` 映射为 `ContentPart::ReasoningContent`）。
3. 历史 messages 拉取即可得到完整 reasoning，前端对齐后无需依赖 redux 缓存即可重建 reasoning 展示。
4. 避免触碰已废弃的 ag-console 与外部独立前端，不产生无谓改动。

## 正面后果

- 历史 reasoning 随消息持久化，前端可稳定还原 agent 的推理过程。
- 消息模型、DB schema、AG-UI 事件协议均无需变更。

## 负面后果与缓解

- 前端需自行从 assistant 消息 content 的 `Reasoning` 块提取展示——由独立前端项目承担，不在本仓库范围。
- reasoning 与文本同消息，token 估算/压缩若需单独评估时需按 content 块识别——现有 `compactor` 已对 `ContentBlock::Reasoning` 单独计数，无需额外处理。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-19 | 初次建档：决策 reasoning 内嵌持久化进 assistant 消息，契约化既有行为 |