# ADR-036：Skill 导入改造为 zip 异步队列

> **状态**：Accepted
> **日期**：2026-09-03
> **关联决策**：ADR-014（PG 队列 + Worker 模式）、ADR-024（Skill/MCP Gateway API 管理，本决策在其 skill 上传范畴内调整补充）

---

## 背景与问题

- 原 `POST /skill/upload` 为同步多文件（multipart 逐文件）上传：用户在请求内一并传输整个技能目录文件，Gateway 同步解压 / 校验 / 落库 / 落盘后一次性返回结果。
- 痛点：
  - 技能包可能包含大量文件，上传 + 解压 + 写入磁盘为**耗时操作**，同步执行会**阻塞主进程**，导致其他请求打不进来（可用性风险）。
  - 前端需逐一选择文件、维护目录结构，交互成本高，也无法表达"整体是一个技能包"。
  - 无任务追溯：失败后无 job 记录，前端得不到可轮询的中间态。

## 决策

将 skill 上传改造为 **zip 压缩包 + 异步任务队列**：

1. 前端上传**单个 `.zip` 压缩包**（multipart 的 `file` 字段，可选 `description`）。
2. Gateway 仅做**轻量受理**：校验 `.zip` 后缀 → 落盘到 `skill-import-staging` 目录 → 插入 `skill_import_jobs`（`status=pending`）→ **立即返回** `{job_id, status: "accepted"}`，不阻塞主进程。
3. **独立 Worker** 异步消费队列：解压 → 安全校验 → 写入 `{skills_dir}/{name}/` 并落库 `agent_skills`，最终标记 `completed`（带 skill_name / file_count）或 `failed`（带 error_message）。机制复用 ADR-014 的 PG 队列 + worker 模式与 `FOR UPDATE SKIP LOCKED` claim。
4. 前端通过 `GET /skill/import/{id}` 轮询最终状态。

新增 `skill_import_jobs` 表（`user_id`, `status`, `filename`, `staging_zip_path`, `description`, `skill_name`, `file_count`, `error_message`, `claimed_at`, `completed_at`）与配置项 `skill-import-staging`（默认 `.skill-import-staging`）。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| zip + PG 队列异步（选用） | 非阻塞、可追溯、可并发限流、失败可重试，复用 ADR-014 成熟模式 | 需前端轮询；新增一张队列表 | 采纳 |
| zip + Go `goroutine`-式在进程内 spawn | 免新表 | 进程重启即丢任务、无调度与限流、无法追溯 | 放弃 |
| 保持同步多文件上传 | 结构简单 | 阻塞主进程、无法表达技能包整体、无任务态 | 放弃 |

## 理由

1. **不阻塞主进程**：耗时操作移到 worker，Gateway 受理即返回，满足用户明确要求（其他请求不受影响）。
2. **复用既有队列基建**：ADR-014 已建立 PG 队列 + worker + stale 恢复 + semaphore 限流模式，skill 导入直接复用，成本低、一致性强。
3. **可追溯与可恢复**：job 行完整记录结果/错误，worker 崩溃后 claim 过期可 stale 重置，避免丢任务。
4. **前端体验更优**：单 zip 表达整个技能包，一次上传、异步轮询，状态清晰（accepted → pending/claimed → completed/failed）。

## 正面后果

- Gateway 主进程不被解压/落盘耗时拖累，吞吐与可用性提升。
- 任务具备唯一 job_id，前端可轮询，错误信息结构化返回可展示。
- 安全校验（path traversal 拒绝、SKILL.md 必须存在、frontmatter `name` 合法）能力保留并集中到 worker。

## 负面后果与缓解

- **前端需实现轮询**（`GET /skill/import/{id}`），交互从"一次性"变为"提交 + 轮询"。缓解：接口契约文档已明确状态机与响应结构。
- **新增队列表与配置项**，模型/迁移/测试面扩大。缓解：遵循既有 entity 宏与迁移登记流程，集成测试覆盖成功/缺 SKILL.md/同名冲突三路径。
- **zip 解压有路径穿越 / zip bomb 风险**。缓解：worker 逐条目路径清洗拒绝穿越与绝对路径，落盘采用雪花 ID 作文件名。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-03 | 初次建档：skill 上传改为 zip 异步队列，复用 ADR-014 模式 |