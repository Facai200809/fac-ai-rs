# 步骤 5：ADR-007 决策建档

> 文件：`decisions/007-ag-ui-wire-format.md`、`decisions/README.md`
> 依赖：[步骤 1](./01-agui-wire-types.md) ~ [步骤 4](./04-contract-sync.md)（决策内容随 wire 格式定稿）
> 执行方式：本步骤**不写代码**，由 `/mas-decision` 技能建档（`rules/coding-rule.md` §11 红线：未建档的决策不得进入编码阶段）

---

## 目标

为"流式输出切换 AG-UI wire 格式"决策建档 ADR-007，并同步 `decisions/README.md` 索引，
使 mas-coding 阶段有据可依（wire 格式属契约级改动，必须归档）。

---

## 建档内容要点（供 /mas-decision 引用）

### 决策

保留 `StreamEventSink` 接口、`LlmProvider::chat_stream` 签名与 redis 通道 `agent:stream:{conversation_id}`，
将线上载荷格式从自有 `StreamEventEnvelope` 切换为 **AG-UI 事件 JSON**（`AguiEnvelope`：
AG-UI 官方事件 + sequence / sessionId / turn 扩展字段）。

### 背景与理由

1. AG-UI 官方事件模型与 MAS 现有 `AgentStreamEvent` 的 start/delta/end 生命周期**近乎 1:1 同构**
   （调研报告 §7.2，2026-08-07 核验），改造收敛为"字段重命名 + 信封换格式"，无 part 聚合负担。
2. web-panel / gateway 未来可直接对接 AG-UI 官方 SDK（TS / Python / Rust）与 CopilotKit 组件生态。
3. Interrupt 审批、TOOL_CALL_RESULT、MESSAGES_SNAPSHOT 等能力为 Phase 2 留好协议位。

### 后果

- **正面**：wire 格式标准化；消费端生态可复用；事件模型同构使改造量小（一个 schema 文件 + sink 翻译层 + CLI 适配）。
- **负面/风险**：
  - wire 格式属契约级变更，需同步 `spec/agent-contract.md`（步骤 4）与 ADR（本步骤）。
  - AG-UI 协议仍 0.x 快速演进（无 1.0，事件类型持续增补），存在版本间迁移成本——应对：只选非弃用事件（REASONING_*），类型集中在 `agui.rs` 单点修改。
  - 治理中立性弱于 MCP / A2A（仍由 CopilotKit 主导）——已评估，不阻塞本期改造。
- **明确不做（Phase 2，单独决策）**：Interrupt 审批（需双向通道 + LoopEngine 暂停/恢复）、TOOL_CALL_RESULT、MESSAGES_SNAPSHOT / STATE_SNAPSHOT、ACTIVITY_*、REASONING_ENCRYPTED_VALUE、SSE/protobuf 出口。

### ADR 元信息

- 编号：007（当前最大 006 已占用；设计文档已预定 `007-ag-ui-wire-format.md`）
- 状态：Accepted
- 日期：2026-08-07
- 关联：调研报告 `docs/research/ag-ui-协议调研报告.md`、设计文档 `docs/design/ag-ui-流式输出改造方案.md`、契约 `spec/agent-contract.md` §6

---

## 调用关系

```
mas-coding 开始前
   │
   ▼
/mas-decision 技能（本步骤）
   ├─ 新建 decisions/007-ag-ui-wire-format.md（按 TEMPLATE.md 填充）
   └─ 更新 decisions/README.md 索引表（一句话描述 ≤ 30 字）
   │
   ▼
mas-coding（实现步骤 1~3 的代码 + 步骤 4 契约）
```

---

## 设计要点

1. **为什么 ADR 建档是计划的一步而非前置**：决策内容依赖 wire 格式定稿（步骤 1~3），
   且建档本身是文档操作（/mas-decision），放在契约同步（步骤 4）之后、集成验证（步骤 6）之前，
   保证 mas-coding 启动时 ADR 已就绪。
2. **为什么必须经 /mas-decision 而非直接写文件**：`rules/coding-rule.md` §11 红线——建档必须走技能流程
   （判断新建/修订、按模板填充、同步索引），禁止跳过存档直接进入编码。
3. **ADR 中只写"为什么"**：wire 字段细节（映射表、扩展字段）归 `spec/agent-contract.md`（步骤 4），
   实现细节归本计划各步骤；ADR 正文不得出现实现代码（`rules/coding-rule.md` §11.2）。

---

## 验收

- `decisions/007-ag-ui-wire-format.md` 存在且按 TEMPLATE.md 填充全部章节，状态 Accepted。
- `decisions/README.md` 索引表新增 007 行（一句话描述 ≤ 30 字）。
- 自检命令无输出：`ls decisions/*.md | grep -v TEMPLATE | grep -v README | while read f; do grep -q "$(basename $f)" decisions/README.md || echo "未登记索引: $f"; done`
- 编码红线确认：mas-coding 开始前 ADR-007 已建档（未建档不得开始步骤 1 编码）。
