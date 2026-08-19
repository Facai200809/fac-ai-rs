# ADR-027：Finish 终止路径消息落库与最终回复物化

> **状态**：Accepted
> **日期**：2026-08-14
> **取代**：无
> **被取代**：无
> **关联决策**：[ADR-018](./018-stop-messages-snapshot.md)（流式单一数据源原则）、[ADR-025](./025-cooperative-run-stop.md)（收口路径重叠，实现协同）、[ADR-026](./026-chat-send-subscribe-split.md)（前端订阅链路受益方）

---

## 背景与问题

线上排查（conversation `7493858466738606083`，2026-08-14）确认 finish 终止路径存在**双缺口**：

- 模型把最终答案放进 `finish(summary)` 工具参数交付（reasoning 型模型行为，`EMPTY CHOICE CONTENT` 为伴随警告、非根因），但：
  1. **持久化缺口**：终止工具检测在 StepEnd checkpoint 之前直接 return，`delta_messages`（finish 轮 assistant 消息 + tool_result）被整体丢弃——run() 末尾的最终 checkpoint 只更新状态不补消息。DB 中 finish 轮消息凭空缺失（雪花 ID 序列缺口可证），job 却标记 `completed`。
  2. **事件缺口**：finish summary 只进入 `LoopOutcome::Completed { text }`，worker 侧仅打日志；事件流上只有 TOOL_CALL 系列事件，无 TEXT_MESSAGE——前端实时拿不到最终文本。
- 两层叠加 = 用户看到的现象：**模型"没有回复"**（流上无文本、库里无消息），与 SSE 断连无关。
- 契约空洞：`agent-contract.md` §3 终止工具行为只规定"提取结果内容退出循环返回 Completed"，未规定消息落库与最终文本交付——EndTurn 路径天然由 assistant 消息 text 块承载最终回复，finish 路径无任何承载。

## 决策

1. **持久化补全**：终止工具（`finish`）触发路径在退出循环前 **MUST** 执行一次 StepEnd checkpoint（唯一写入口不变），finish 轮的 assistant 消息（reasoning + finish tool_use）与 tool_result 全量落库。
2. **最终回复物化为独立 assistant text 消息**：finish 触发时，`summary` **MUST** 物化为一条独立的 assistant 消息（内容为 text 块），与 finish 轮消息在同一 checkpoint 事务内落库。由此确立不变式：**`LoopOutcome::Completed { text }` 的最终文本恒有一条 assistant text 消息承载**——EndTurn 与 finish 两条收尾路径语义对齐（EndTurn 路径该消息天然存在，不变式本就成立，本次为 finish 路径补齐）。
3. **事件侧走既有 TEXT_MESSAGE 三段式**：物化消息 **MUST** 以标准 `TEXT_MESSAGE_START → CONTENT → END` 事件序列发布（复用既有事件链与独立 messageId，零新事件类型），前端实时渲染与 DB 历史回放同源一致。
4. **summary 为空时跳过物化**：`summary` 为空串则不产生物化消息（对齐空响应防御"不产生空消息"原则），事件侧同样不发。
5. **存量数据不回补**：历史对话缺失的 finish 轮消息无法重建，不做数据迁移。
6. **带条件的豁免（修订，2026-08-19）**：默认禁止把工具参数当正文——正文只来源于模型流式输出、SSE 走 `text_*` 事件。
   `finish` 仅在**无任何真实正文**时才允许用非空 `summary` 物化填充为正文；若 finish 轮 assistant 已流式产出真实正文
   （正文+工具调用同响应），则正文即最终答，**MUST NOT** 物化 `summary`、**MUST NOT** 发布其 TEXT_MESSAGE 事件，
   `summary` 仅留存于 `ToolUse.input` 参数。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A. 落库补全 + 独立 assistant text 消息物化 + TEXT_MESSAGE 三段式 | 修复双缺口；流/库同源；EndTurn/finish 语义对齐；resume 上下文完整 | summary 双份存储（tool_use args + 物化消息）；每 run 多一条消息 | **采纳** |
| B. 只补落库，不物化（前端从 tool_use 参数提取 summary 渲染） | 消息数最少 | 前端承担提取逻辑；REST 历史回放无 text 消息，与流式渲染不一致；resume 上下文里 LLM 看不到自己最终陈述 | 放弃 |
| C. 只补事件不落库（TEXT_MESSAGE 临时发、库里不留） | 改动最小 | 流/库不一致，刷新即丢（正是本次事故形态的变体）；违背 ADR-018 单一数据源精神 | 放弃 |
| D. 物化进 finish 轮同一消息（content 追加 text 块） | 不新增消息记录 | 块顺序语义别扭（summary 是 finish 的"结果"，却排在 tool_use 块前）；messageId 与 tool_call 链路纠缠，TEXT_MESSAGE 事件映射复杂 | 放弃 |

## 理由

1. **不变式对齐**：两条收尾路径（EndTurn / finish）产出的 `Completed { text }` 应有同构的承载——EndTurn 的 text 天然是 assistant 消息，finish 的 summary 物化后语义完全对齐，前端与 resume 无需感知路径差异。
2. **单一数据源（ADR-018 精神）**：流式事件与 DB 消息从同一物化消息发出，杜绝"事件有、库里没有"（本次事故形态）与"库里有、事件没有"两种不一致。
3. **前端零适配**：TEXT_MESSAGE 三段式是前端既有渲染链路，物化消息零新事件类型、零客户端改动；ADR-026 的断连重订阅 + REST 补齐同样直接受益。
4. **resume 上下文完整**：后续 run 的 LLM 能看到上一轮的最终陈述（物化 text 消息），而非只看到一个 finish 工具调用记录——多轮对话连贯性。
5. **独立消息优于同消息加块（A vs D）**：一条消息一个语义（tool 轮 vs 最终陈述轮），messageId 独立、事件映射直白；content 块多类型混排在回放渲染上反而引入顺序歧义。
6. **双份存储冗余可接受**：tool_use args 里的 summary 与物化文本并存是轻微冗余，但物化正是把"藏在工具参数里的答案"显性化为对话内容——这是修复而非重复。
7. **豁免的必要性（修订）**：摸底发现模型会在同一响应里既流式输出真实正文、又调 `finish`（正文+工具同响应）。此时若无条件物化 summary，就会出现"前端实时见正文、落库后正文消失、只剩 summary 冒充正文"的吞输出事故（conversation `7495671980906123271` 批次 2）。故仅当本轮无任何真实正文时才允许 summary 兜底，从根上禁止工具参数冒充正文。

## 正面后果

- finish 路径的最终回复实时可见（TEXT_MESSAGE 事件）且历史可查（DB 消息），"模型没有回复"类事故根除。
- 雪花 ID 序列不再出现缺口，审计链完整（assistant + tool_result 全落库）。
- EndTurn / finish 收尾路径消息形态统一，前端与 resume 逻辑简化。
- 修复与 ADR-025 的 stop 收口在 run_inner 终止路径上自然合流（同一批收尾代码），实现协同。

## 负面后果与缓解

- **summary 双份存储（仅无正文兜底路径存在）**：无真实正文时 tool_use args 与物化 text 消息并存。
  - 缓解：冗余微小且语义不同（调用参数 vs 对话内容）；有正文时经豁免不物化，无双份。
- **每 run 消息数 +1**：消息表增长略增。
  - 缓解：量级可忽略；与 EndTurn 路径消息数对齐（本来就该有）。
- **`finish` 工具语义微调**（从"仅终止"变为"终止 + 物化 summary"）：极端情况下模型若把超长内容塞 summary，物化消息同样超长。
  - 缓解：对齐工具输出截断策略即可（实现计划纳入）；契约同步时更新 finish 工具描述。
- **存量历史对话无最终回复消息**：无法重建。
  - 缓解：明确不回补（决策 5）；如需可在前端对旧数据做 tool_use 提取兜底（非本决策范围）。
- **契约级变更**：`agent-contract.md` §1（LoopOutcome 映射表）、§3（终止工具行为 MUST 条款）、工具表 finish 行为描述需同步；经 /facai-contract 执行。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-14 | 初次建档：finish 终止路径补 StepEnd checkpoint；summary 物化为独立 assistant text 消息并走 TEXT_MESSAGE 三段式事件；确立 Completed.text 恒有消息承载不变式 |
| 2026-08-19 | 增加带条件豁免（决策 6）：默认禁止工具参数当正文；仅当 finish 轮无真实正文时才允许用 summary 兜底物化；正文+工具同响应时不物化不发布，杜绝 summary 冒充正文的吞输出 |
