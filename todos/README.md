# FacAI 待办（TODOs）

> 跟踪**已决策（ADR Accepted）尚未落地**的改造事项。完成一项勾一项，全部落地后整项归档。
> 决策依据一律以 `decisions/` 对应 ADR 为准，本目录只做执行跟踪，不重复决策内容。

---

## Chat 链路三项改造（2026-08-14 决策，同链路，建议合并实施）

> 来源：线上排查 conversation `7493858466738606083`（finish 轮消息缺失事故）。
> 三项 ADR 动的代码高度合流（`run_inner` 终止路径 + gateway chat 链路），建议一份合并实现计划。

### 1. [ADR-027：Finish 终止路径落库与最终回复物化](../decisions/027-finish-summary-materialization.md)（事故根因，最高优先）

- [ ] finish 终止路径退出循环前补 StepEnd checkpoint（finish 轮 assistant + tool_result 全量落库）
- [ ] summary 物化为独立 assistant text 消息（与 finish 轮同事务；空 summary 跳过物化）
- [ ] 物化消息以 TEXT_MESSAGE 三段式事件发布（独立 messageId）
- [ ] summary 超长截断策略对齐工具输出截断（tool-output-max-bytes）
- [ ] 单测：finish 收口消息完整性 / 空 summary 不产消息 / 事件三段式顺序

### 2. [ADR-026：Chat 发送与订阅拆分](../decisions/026-chat-send-subscribe-split.md)（破坏性接口变更，需前后端协同）

- [x] POST /chat 改纯触发：返回 JSON 受理响应（不再升级 SSE），状态校验语义不变
- [x] 新增 GET /chat/stream?conversation_id=xxx 订阅端点（conversation_id 必填，归属校验同 POST）
- [x] 订阅建立即推 RAW 就绪确认事件；run 终态事件（RUN_FINISHED / RUN_ERROR）后关流
- [x] 移除 SSE idle 超时假 RUN_ERROR 兜底（保留 keep-alive）
- [x] OpenAPI 存根（ChatOpenApi）同步更新 /chat 响应形态 + 新增 /chat/stream 条目
- [x] `docs/external/frontend-integration-guide.md` 重写（create → 订阅 → 发送时序、断连重订阅、@ag-ui/client 适配结论）

### 3. [ADR-025：协作式停止 Run](../decisions/025-cooperative-run-stop.md)（新增能力）

- [ ] Redis 取消标志 `agent:cancel:{conversation_id}`（POST /chat 入队清除 + run 入口原子 DEL 判定即停 + 收口删除；TTL 兜底降级为卫生性清理）
- [ ] 两级安全点：run 入口原子 DEL + 每轮循环头；LLM 流式消费循环 chunk 级检查
- [ ] `LoopOutcome::Stopped` 变体 + 收口映射（persist_step(status="stopped") → RUN_FINISHED { outcome: Success, stopReason: "stopped" } → job completed → conversation stopped）
- [ ] POST /chat/stop 端点（幂等；未收口 job（pending/claimed）写入标志 / waiting 提示走 resume / 已结束不写标志）
- [ ] chunk 级中断的部分输出按消息格式完整组装（专项测试）

### 共同前置 / 收尾（三 ADR 一起走）

- [ ] `/facai-contract` 同步 spec：
  - agent-contract：§1 LoopOutcome 映射表（+Stopped、finish 落库/物化 MUST）、§3 终止工具行为、状态机流转
  - api-contract：/chat 端点表整体改写（POST 纯触发 + GET /chat/stream + POST /chat/stop）
  - database-contract：`stopped` 预留转启用
- [ ] `/facai-plan` 出合并实现计划（025 + 026 + 027）
- [ ] 实施完成后 `/facai-selfcheck`（契约同步 + 编译 + 测试）并提交

---

## 外部系统开放接口（2026-09-28 决策，三 ADR）

> 来源：`docs/research/外部系统开放接口-租户key鉴权与外部身份方案讨论稿.md`（已定版并建档）。
> 三项：[ADR-059 作用域对齐](../decisions/059-resource-scope-alignment.md)（**批一，已出计划** `docs/plans/59-resource-scope-alignment/`）、[ADR-058 外部用户身份](../decisions/058-external-user-identity.md)、[ADR-057 租户 key 开放通道](../decisions/057-tenant-key-open-channel.md)。
>
> **依赖关系**：`ADR-058` 是 `ADR-057` 的**硬依赖**（通道中间件要 upsert 身份映射，依赖 `kind` 列与映射表）；`ADR-059` 是 `ADR-057` 的**开放前提**（开放子集含 `GET /open/v1/conversation/{id}`）。`058` 与 `059` 互不依赖。
> **批次安排**：批一 = 059（已实施）；**批二 = 058 + 057（计划已出** `docs/plans/057-058-open-channel/`，待实施**）**。

### 批二待办：拆实现计划并实施（ADR-058 + ADR-057）

- [x] **拆计划**：已出一份计划 `docs/plans/057-058-open-channel/`（**合一份、按阶段切分**——管理员 2026-09-28 定；两 ADR 动的代码合流度高，先例 `24-llm-resource-db` 覆盖 ADR-031/032/033），覆盖 ADR-058 决策 1–11 + ADR-057 决策 1–17，共 9 步
- [x] **规模控制**：9 步（在 `facai-plan` 5–10 步上限内）；阶段 1 = 步骤 01–02（ADR-058，可独立上线），阶段 2 = 步骤 03–07（ADR-057），收口 = 步骤 08–09
- [ ] **阶段 1（ADR-058 身份与 schema）**：步骤 01 新表 `ext_user_identities` + `sys_users.kind`（`platform` | `external`，`NOT NULL DEFAULT 'platform'`）+ migration；步骤 02 影子账号与幂等开户、登录显式拒绝 `kind=external`、管理端用户列表过滤 `kind=platform`
- [ ] **阶段 2（ADR-057 通道与进程）**：步骤 03 `build_router` 参数化（子集挂载 + 独立路由清单 + 中间件开关）与 multipart 路由拆分；步骤 04 裁剪版配置与 `validate_for(role)` 按角色校验（含反向检查「open 进程不得持有 jwt-secret」）；步骤 05 `/open/v1` 前缀 + `tenant_key_auth` 中间件 + `sys_tenant_keys` 表；步骤 06 租户 key 管理 Namespace `/app-key`（**须登记 `ADMIN_PATHS`**，否则任意登录用户可自签 key）；步骤 07 `fac open-gateway` 子命令（同二进制、不拆 crate）+ 独立 snowflake node_id（+16）+ 开放子集 8 类端点（含 `/upload` `/media`）
- [ ] **前置约束**：阶段 2 依赖阶段 1；对外开放依赖 ADR-059（批一）已上线；开放子集**复用** ADR-059 的归属校验，不得另写一套
- [ ] **收口**：同步 spec（auth / api / database / migration）+ `DEPLOYMENT.md` + 外部接入指引（计划步骤 08）；验收自检（计划步骤 09）；提交

---

## 已完成

（暂无）
