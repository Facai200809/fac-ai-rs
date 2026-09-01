# ADR-032：对话启动按会话绑定 Agent

> **状态**：Accepted
> **日期**：2026-08-24
> **关联决策**：ADR-031（用户自定义 Agent 与资源资产模型）

---

## 背景与问题

- ADR-031 确立了用户自定义 agent 的定义模型与绑定表（agent ↔ skill / mcp），但**运行时装配只在 CLI 路径（`agent::build_persistent_engine`）落地**；线上真实对话链路（`/chat` → `agent_run_jobs` → worker → `AgentSession::new_persistent`）**完全没有消费 agent 绑定**，仍按租户全量 skill/mcp + 配置默认 model + MASTER prompt 装配。
- 由此出现**两条装配路径分叉**：CLI 路径已支持 agent 绑定，worker 路径完全不支持。线上 `/chat` 启动的对话无法绑定 agent，产品层"用户自定义 agent"无法实际驱动对话运行。
- 需要明确：对话如何绑定 agent？不绑定时如何兜底？agent 的 model 字段如何在模型选择中生效？

## 决策

将 agent 绑定纳入对话启动机制，四项核心决策：

| # | 决策 | 内容 |
|---|------|------|
| 1 | **绑定粒度：每个对话绑定一次** | 创建对话时传 `agent_id` 落到 `conversation.agent_id`（现有列，ADR-031 已建）。该对话后续每轮 `/chat` 均沿用此 agent；运行期按需读取，不随每次输入临时更换 |
| 2 | **未绑定的兜底** | `conversation.agent_id` 为空时**维持当前默认行为**：按租户装配 mcp/skill（受全局配置开关控制）、全局默认 model、MASTER 系统提示词。向后兼容存量会话 |
| 3 | **模型选择优先级** | `conversation.model`（显式指定时**最高优先级**，可覆盖绑定 agent）> `agent.model`（agent 绑定时，**必填不得为空**）> 全局默认 `cfg.agent.llm`。`conversation.model` 字段保留不移除；绑定 agent 时若 `conversation.model` 未显式非 0 且 `agent.model` 为空，视为装配错误，不得静默回退 |
| 4 | **消除双路径分叉** | CLI 的 `build_persistent_engine` 与 worker 的 `AgentSession::new_persistent` 统一复用同一套 agent 绑定装配逻辑，避免再次漂移 |

备选方案对比：

**决策 1（绑定粒度）：**

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 每个对话绑定一次（采纳） | 复用现有 `conversation.agent_id` 列与 ADR-031 语义；会话是 agent 稳定属性 | 对话中途不能换 agent | 采纳 |
| 每次 /chat 输入可指定 | 灵活、可随时换 | 需改 `RunAgentInput` 与 job 表；历史上下文模型/工具不一致 | 放弃 |

**决策 2（未绑定兜底）：**

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 维持当前默认行为（采纳） | 向后兼容存量会话、语义最小变化 | 不绑定仍是租户全量工具 | 采纳 |
| 裸通用会话（不加载任何工具） | 对话干净、无工具副作用 | 改变存量会话行为、破坏向后兼容 | 放弃 |

## 理由

1. **复用 ADR-031 既有构件**：`conversation.agent_id` 列、`resolve_def`、`materialize_skills`、`enable_mcp(bound)` 均已具备，本次仅需把同一套装配语义接入 worker 路径，不新建数据模型。
2. **对话绑定一次符合产品直觉**：agent 是会话的能力/人格载体，属于会话的稳定属性；绑定语义与前端"新建会话时选 agent"一致，避免中途切换导致上下文混乱。
3. **未绑定维持现状是最小侵入**：存量无绑定会话行为零变化，风险最低；"裸会话"作为未来能力可另立决策。
4. **model 优先级清晰**：会话级显式指定模型最高优先级，允许用户在对话创建时灵活选择模型覆盖绑定 agent 的默认模型；`conversation.model` 未显式指定时，agent 独享模型选择权，杜绝"绑定了却用错模型"；保留字段兼容存量数据，未绑定时仍可作为会话级选择。
5. **消除分叉是架构卫生**：两条装配路径漂移已产生实际 bug（线上不消费 agent），统一装配逻辑杜绝同类问题复现。

## 正面后果

- 线上 `/chat` 启动的对话真正支持绑定 agent，运行其 skill / mcp / model / custom_system_prompt。
- 装配语义单一来源，CLI 与 worker 行为一致，避免路径级漂移。
- 存量会话与未绑定会话行为完全不变，升级无感。

## 负面后果与缓解

- **绑定 agent 的会话中途改 agent 需重建会话**。缓解：明确"每个对话绑定一次"为产品定义，前端提供新建/重建会话入口。
- **agent.model 必填的强约束若数据不洁会装配失败**。缓解：装配期对空 model 显式报错（而非静默回退），并在创建/更新 agent 的校验面要求 model 非空。
- **装配逻辑复用涉及对 `AgentSession::new_persistent` 的构造顺序调整**（provider 需在解析 conversation 之后按 model 决定）。缓解：纳入实现计划，测试覆盖绑定与未绑定两分支。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-24 | 初次建档：确立对话按会话绑定 agent 的运行时决策——绑定粒度（每对话一次）、未绑定维持现状、模型优先级（agent.model 必填 > conversation.model > 全局默认）、消除 CLI/worker 装配分叉。关联 ADR-031 |
| 2026-08-26 | 修订（依 ADR-033）：模型选择链末级「全局默认 `cfg.agent.llm` 兜底」迁移为 `llm_models.is_default` 兜底模型；`agent.model`、`conversation.model` 均改为接收 `model_id`，模型解析全链路收敛 DB，配置文件不再提供 LLM 调用资源。**决策 1/2/4 保持不变** |
| 2026-09-01 | 修订（模型优先级反转）：`conversation.model_id`（显式非 0）成为最高优先级，可覆盖绑定 agent 的 `model_id`；`agent.model_id` 仅在 conversation 未显式指定时生效；强约束「绑定 agent 且 model 为空」在 conversation 未显式指定时仍报错（不静默回退）。**决策 1/2/4 保持不变** |