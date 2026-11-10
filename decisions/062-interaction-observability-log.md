# ADR-062：AI 交互可观测日志底座

> **状态**：Accepted
> **日期**：2026-11-10
> **关联决策**：ADR-006（batch/turn 坐标）、ADR-030（reasoning 持久化）、ADR-061（usage 计费记录）

---

## 背景与问题

- 与 AI 的每次交互（一次 LLM 推理）涉及完整系统提示词、请求上下文消息列表、模型的思考（reasoning）、正文（text）、工具调用（tool_call）与工具返回（tool_result）等多类数据，目前只有 `chat_messages`（对话侧消息）与 `tool_executions`（截断审计）两个视角，均无法还原"模型到底看到了什么、输出了什么"。
- 排查线上会话异常（空响应、工具配对断裂、上下文污染）时缺少一份按会话 / batch / turn 可直接 SQL 追溯的完整交互明细。

## 决策

- 新增**单张日志表 `ai_interaction_logs`**，作为 AI 交互可观测的数据底座：一次 LLM 推理（一个 turn）产生的每个可观测元素各占一行，字段为会话 id、batch、turn、seq（turn 内序号）、角色（role）、类型（entry_type）、内容（content jsonb）。
- `entry_type` 枚举：`system_prompt`（完整系统提示词，不截断）、`request_messages`（请求上下文消息坐标列表 `[{role, batch, turn}]`）、`reasoning`（模型思考）、`text`（正文）、`tool_call`（工具调用，含 id / name / args）、`tool_result`（工具返回，含 tool_use_id / content / is_error）、`error`（LLM 调用失败原因）。
- `role` 沿消息角色语义：`system` / `user` / `assistant` / `tool`。
- 内容**不做截断**（区别于 `tool_executions` 的 4KB 审计截断）——可观测日志的价值在完整性。
- 写入为**旁路**：落库失败仅 warn 不阻断推理闭环（对齐 ADR-061 的 usage 记录语义）。
- 写入点收敛在 LoopEngine：REASON 前写 `system_prompt` + `request_messages`，响应后写 `reasoning` / `text` / `tool_call`，FEEDBACK 写 `tool_result`，LLM 失败路径写 `error`。不新增写入口，不改动 checkpoint 唯一写入口机制（本表为旁路观测，非业务落盘）。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 单表按元素分行（本方案） | 一张表覆盖全要素；按 conversation/batch/turn 直接追溯；粒度细可单查某一元素 | 行数多（每 turn 约 3~10 行） | 采纳 |
| 每 turn 一行整包 jsonb | 行数少 | 单行过大（完整 system prompt + 全量消息），查询/更新粒度粗，追加元素要改行 | 放弃 |
| 复用 `chat_messages` / `tool_executions` 扩字段 | 无新表 | 请求侧数据（系统提示词、消息坐标）无处安放；业务表混入观测语义 | 放弃 |
| 文件日志（logs/mas.log） | 零迁移 | 无法 SQL 追溯、无结构化坐标、与 DB 数据割裂 | 放弃 |

## 理由

1. 用户明确倾向一张日志表；按元素分行让"角色、类型、内容"三字段语义统一，新增元素类型只是新 `entry_type` 值，不改表结构。
2. `request_messages` 用坐标列表（batch/turn + role）而非全量内容回放：消息本体已在 `chat_messages` 可查，日志只存引用即可还原请求视图，避免双写大字段。
3. 不截断：`tool_executions` 已承担截断审计职责，本表定位是完整可还原，二者互补不重复。
4. 旁路写入 + 失败仅 warn：观测底座不能成为对话可用性的单点故障。

## 正面后果

- 任一会话的每次推理可按 `(conversation_id, batch, turn, seq)` 完整还原：模型看到了什么（system_prompt + 消息坐标）、想了什么（reasoning）、说了什么（text）、调了什么工具（tool_call）、工具回了什么（tool_result）。
- 与 ADR-061 usage 表同坐标（conversation/batch/turn），成本与行为可交叉分析。

## 负面后果与缓解

- 行数增长快（每 turn 多行）：日志表只增不改，后续可按 `created_at` 做归档/清理策略（本期不做）。
- 不截断导致单行可能很大（超长工具返回）：接受——定位是完整可还原；PG TOAST 自动处理大字段。
- 写入点分散在 LoopEngine 多处：收敛为 store 单一方法族 `save_interaction_*`，失败统一 warn。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-11-10 | 初次建档 |
