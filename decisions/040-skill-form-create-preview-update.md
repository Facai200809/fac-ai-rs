# ADR-040：Skill 前端表单直填创建 + zip 预览解析 + 更新接口 + allowed-tools 白名单

> **状态**：Accepted
> **日期**：2026-09-08
> **关联决策**：ADR-024（Skill/MCP Gateway API 管理）、ADR-031（agent 资源/资产模型）、ADR-035（Skill 捆绑脚本可信执行工具）、ADR-036（Skill 导入 zip 异步队列）、ADR-039（技能存租户隔离目录）

---

## 背景与问题

- 技能创建原先只有两条路：CLI 本地安装（内置）与 `POST /skill/upload` zip 异步导入（ADR-036）。前端无法用结构化表单直接创建一个技能——必须先把技能打成 zip 走异步导入，交互重、无即时反馈。
- `allowed-tools`（SKILL.md frontmatter 的激活期间工具白名单，ADR-035 引入）只有 zip 导入时由 worker 解析写入，表单建技能无落库入口。
- 技能元数据（描述 / 版本 / 作者 / 可见性 / 白名单）创建后无法单独修正，只能删了重建。

## 决策

在既有 zip 异步导入（ADR-036）之外，新增一套**前端表单直填**的技能管理闭环：

1. **`POST /skill/preview`**（multipart zip，只解析校验**不落库**）：前端先上传 zip → 服务端做完整校验（`.zip` 后缀、zip-bomb 条目上限 1000、单文件读取上限 50MB、缺 `SKILL.md` 拒绝、frontmatter 缺 `name` 拒绝、扩展名白名单、路径穿越防护）→ 解析 `SKILL.md` frontmatter 返回 `{name, description, version, author, allowed_tools, file_count}` 供前端回填输入组件，允许用户在表单中二次编辑。
2. **`POST /skill/create`**（JSON 直填 DB 字段）：`{name, description, trust_level?, version?, author?, visibility?, allowed_tools?}` 落库，创建 `{skills_dir}/{tenant_id}/{name}/` 目录（沿用 ADR-039 租户分目录），`source="tenant"`、`enabled=true`、`owner_user_id` 取 JWT。
3. **`PUT /skill/{id}`**：元数据 Option 部分更新；改 `name` 时同步重命名技能目录。
4. **新增 `agent_skills.allowed_tools` JSONB 列**（可空）：存激活期间工具白名单数组，`NULL` = 未声明按默认策略；三个接口统一维护。
5. 既有 `POST /skill/upload` zip 异步导入**保留不变**，作为另一条并行入口。

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 仅表单直填 + preview 回填（本决策） | 创建可视化、可二次编辑、即时反馈，与 zip 异步导入互补 | 需新增 preview/create/update 三接口与一列迁移 | 采纳 |
| 复用 zip 导入产出后前端再落库 | 无新接口 | 创建路径割裂两段、无法结构化校验、每次都要打包 zip | 放弃 |
| `allowed_tools` 仅支持 zip 解析 | 改动小 | 表单建技能无白名单入口，能力不闭环 | 放弃 |

## 理由

1. **创建路径闭环**：preview 让"导入现成 zip → 回填审核 → 确认落库"可交互，create 让"从零表单建技能"可行，二者共享同一落库接口，语义一致。
2. **只解析不落库**：preview 复用 worker zip 校验逻辑但不写 DB / 不入队 / 不落盘，天然无副作用，前端二次编辑后再走 create，避免预览即污染数据。
3. **元数据可修正**：update 提供独立更新通道，避免删了重建；改 name 同步重命名目录，与 `base_dir` 单一事实源（ADR-039）保持一致。
4. **白名单字段收敛**：`allowed_tools` 用 JSONB 对齐 SKILL.md frontmatter 语义，与 zip 导入 worker 解析出的白名单同构，两端互不冲突。

## 正面后果

- 前端可全流程可视化创建与编辑技能，降低上手成本。
- `allowed_tools` 在表单路径有落库入口，激活期策略不再只依赖 zip 导入。
- update 补足资源生命周期管理，元数据可维护。

## 负面后果与缓解

- **新增三接口 + 一列迁移**，测试与契约面扩大。缓解：接口走 Endpoint 框架自动登记 openapi，校验逻辑与单测对齐既有 zip 导入规则。
- **preview / create 绕过异步 worker 的安全校验放宽**（create 不解析 zip，因无 SKILL.md 可校验）。缓解：preview 仍做完整 zip 校验兜底；create 仅受 name/description/白名单格式校验约束，与"先 preview 后 create"的推荐流程配合。
- **同名冲突策略**：create / update 受限同租户 `(tenant_id, name)` 唯一，防止与 zip 导入或既有技能撞名。缓解：校验返回明确 422，前端可提示改名。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-08 | 初次建档：技能前端表单直填创建 + zip 预览解析 + 更新接口 + allowed-tools 白名单字段 |