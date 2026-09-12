# ADR-047：Agent 绑定归属门禁改为租户维度

> **状态**：Accepted
> **日期**：2026-09-12
> **修订**：`Amends: 032`（决策 1 的归属校验语义）
> **关联决策**：ADR-031（资源资产归属）、ADR-032（对话按会话绑定 agent）

---

## 背景与问题

- Agent 归属门禁在 `POST /conversation/create`（`validate_agent_binding`）与运行时 resolver（`resolve_runtime_cfg`）双重校验：要求绑定 agent `owner_user_id ∈ {当前用户, 0}`。
- 该用户级门禁误伤了**同租户内由他人创建的 agent**：租户管理员/同事创建的「教育智能体」等 agent，同租户其他用户无法绑定启动对话，返回 422「不归属当前用户」。
- 产品语义上，agent 是**租户级资产**（ADR-031），`tenant_id`（组织）与 `owner_user_id`（个人）两级并存；绑定对话的隔离边界应落在组织（租户）维度，而非个人维度——否则同一组织内部无法共享 agent 驱动会话。

## 决策

- **归属门禁仅校验租户**：绑定 agent 必须 `tenant_id == conversation.tenant_id`，**不再校验 `owner_user_id`**。同租户任意用户均可绑定/使用该 agent。
- 双层校验同步修订：
  - API 层 `validate_agent_binding`：存在 + `tenant_id` 一致 + 未软删 + `enabled` + `model_id` 非空；删除 `owner_user_id` 白名单判定。
  - 运行时 resolver：仅 `meta.tenant_id == ctx.tenant_id()`，否则 warn + 降级为未绑定。
- `owner_user_id` 仍保留为资源资产的一等字段（ADR-031 决策 3），仅用于**创建/管理权限（CRUD）**，不再作为跨用户绑定隔离依据。

## 理由

1. **对齐资产模型**：ADR-031 确立 agent/skill/mcp 为租户 + 个人两级资产，组织维度的隔离边界是 `tenant_id`；跨用户共享属于组织内部协作，不应被 `owner_user_id` 阻隔。
2. **修复真实越权/可用性矛盾**：用户级门禁使同租户共享 agent 无法驱动会话，构成产品缺陷；租户维度仍保留跨租户隔离（安全底线不破）。
3. **双层校验口径一致**：API 层负责 early-fail 拒绝，运行时 resolver 负责权威兜底，两者同步改为租户维度，避免口径漂移。

## 正面后果

- 同租户内他人创建的 agent 可被正常绑定启动对话（如租户级「教育智能体」）。
- 跨租户越权仍被 API 层拒绝、运行时降级，安全边界不变。
- 归属语义与 ADR-031 资产模型一致，收敛为一个清晰的隔离维度。

## 负面后果与缓解

- **同租户内更多人可复用某 agent**，可能放大误配置/资源消耗面。缓解：`model_id` 非空强约束与预算上限（`max_cost_usd`）仍在；agent CRUD（改名/删除/改配置）仍限 owner 本人管理。
- **旧的超集白名单不再适用**。缓解：契约与 ADR 同步更新，明确「仅按租户隔离」语义。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-12 | 初次建档：agent 绑定归属门禁由「owner ∈ {user, 0}」改为「仅租户维度」，API 层与运行时 resolver 同步修订，修订 ADR-032 决策 1 语义 |