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

1. **`POST /skill/preview`**（multipart zip）：前端先上传 zip → 服务端做完整校验（`.zip` 后缀、zip-bomb 条目上限 1000、单文件读取上限 50MB、缺 `SKILL.md` 拒绝、frontmatter 缺 `name` 拒绝、扩展名白名单、路径穿越防护）→ 解析 `SKILL.md` frontmatter，并将 zip 内文件**直接落盘**到 `{skills_dir}/{tenant_id}/{name}/`，返回 `{name, description, version, author, allowed_tools, file_count, base_dir}` 供前端回填输入组件，允许用户在表单中二次编辑。可选字段 `update_skill_id` 作为"更新已存在技能"的覆盖开关：目标目录冲突时携带则**先删后写覆盖**，未携带则 422 报错提示先更新或删除旧技能。
2. **`POST /skill/create`**（JSON 直填 DB 字段）：`{name, description, base_dir(MUST), trust_level?, version?, author?, visibility?, allowed_tools?}` 落库；`base_dir` 须携带 preview 返回的技能目录**相对路径** `{skills_dir}/{tenant_id}/{name}`（对齐 ADR-039/worker/运行时约定，作为相对进程 cwd 解释，不做绝对路径要求；仅校验位于本租户作用域内、目录名与 `name` 一致、目录已存在），落库时不再二次解析 zip。`source="tenant"`、`enabled=true`、`owner_user_id` 取 JWT。
3. **`PUT /skill/{id}`**：元数据 Option 部分更新；可选传入 `base_dir`（来自 preview 落盘目录，走与 create 同款校验），传入时以传入值为准、改名时清除旧目录；未传 base_dir 且改 `name` 时同步重命名技能目录。
4. **新增 `agent_skills.allowed_tools` JSONB 列**（可空）：存激活期间工具白名单数组，`NULL` = 未声明按默认策略；三个接口统一维护。
5. 既有 `POST /skill/upload` zip 异步导入**保留不变**，作为另一条并行入口。

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| 仅表单直填 + preview 回填（本决策） | 创建可视化、可二次编辑、即时反馈，与 zip 异步导入互补 | 需新增 preview/create/update 三接口与一列迁移 | 采纳 |
| 复用 zip 导入产出后前端再落库 | 无新接口 | 创建路径割裂两段、无法结构化校验、每次都要打包 zip | 放弃 |
| `allowed_tools` 仅支持 zip 解析 | 改动小 | 表单建技能无白名单入口，能力不闭环 | 放弃 |

## 理由

1. **创建路径闭环**：preview 让"导入现成 zip → 回填审核 → 确认落库"可交互，create 让"从零表单建技能"可行，二者共享同一落库接口，语义一致。
2. **preview 落盘 + base_dir 传导**：preview 把 zip 文件直接落到技能目录，返回 `base_dir` 由前端原样带回 create 落库，create 不再二次解析 zip，实现一次解析、两段利用，避免重复工作与异步 worker 的时序耦合。
3. **元数据可修正**：update 提供独立更新通道，避免删了重建；改 name 同步重命名目录，与 `base_dir` 单一事实源（ADR-039）保持一致。
4. **白名单字段收敛**：`allowed_tools` 用 JSONB 对齐 SKILL.md frontmatter 语义，与 zip 导入 worker 解析出的白名单同构，两端互不冲突。

## 正面后果

- 前端可全流程可视化创建与编辑技能，降低上手成本。
- `allowed_tools` 在表单路径有落库入口，激活期策略不再只依赖 zip 导入。
- update 补足资源生命周期管理，元数据可维护。

## 负面后果与缓解

- **新增三接口 + 一列迁移**，测试与契约面扩大。缓解：接口走 Endpoint 框架自动登记 openapi，校验逻辑与单测对齐既有 zip 导入规则。
- **preview / create 绕过异步 worker 的安全校验放宽**（create 不解析 zip，因无 SKILL.md 可校验）。缓解：preview 仍做完整 zip 校验兜底；create 仅受 name/description/白名单格式校验约束，与"先 preview 后 create"的推荐流程配合。
- **同名冲突策略**：create / update 受限同租户 `(tenant_id, name)` 唯一，防止与 zip 导入或既有技能撞名。缓解：校验返回明确 422，前端可提示改名；preview 目标目录冲突时可通过 `update_skill_id` 先删后写覆盖。
- **preview 落盘不回收**：preview 落盘不做回收，未确认创建会残留未登记的孤儿技能文件；携带 `update_skill_id` 时预览即先删后写新版本，但用户尚未确认提交（未调 create），出现"未确认就先覆盖了新版本"，易显不可控。缓解：二者均属**可接受缺陷**，已记录到 api-contract 与修订记录，后续需引入确认后原子提交/回滚机制与孤儿文件清理。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-08 | 初次建档：技能前端表单直填创建 + zip 预览解析 + 更新接口 + allowed-tools 白名单字段 |
| 2026-09-08 | 修订：preview 由"只解析不落库"改为**解压后文件直接落盘**到 `{skills_dir}/{tenant_id}/{name}/` 并返回 `base_dir`；`POST /skill/create` 新增 **MUST 必传 `base_dir`**（携带 preview 返回值落库，免二次解析），去掉 create 侧建空目录逻辑。记录**已知缺陷（a）**：preview 落盘不做回收，未确认创建会残留未登记的孤儿技能文件，暂属可接受，后续需补清理/重扫机制 |
| 2026-09-08 | 修订：preview 新增可选字段 `update_skill_id`，作为"更新已存在技能"的存在性覆盖开关——目标目录冲突时携带则**先删后写覆盖**（避免残留旧版本文件），未携带则 422 报错提示先更新或删除旧技能。`update_skill_id` 仅作覆盖信号，不校验其指向的 DB 记录。并记录**已知缺陷（b）**：携带 `update_skill_id` 时预览即先删后写新版本，但用户尚未确认提交（未调 create），出现"未确认就先覆盖了新版本"，易显不可控，属可接受，后续需引入确认后原子提交/回滚机制 |
| 2026-09-08 | 修订：`PUT /skill/{id}` 更新接口支持可选传入 `base_dir`（与 create 共用 `validate_base_dir`，校验：相对路径 `{skills_dir}/{tenant_id}/{name}`、租户作用域内、目录名与最终 name 一致、目录已存在，不做绝对路径要求）。传入时以传入值为准写入 `base_dir`，改名时清除旧 stale 目录；未传且改 name 则沿用重命名目录逻辑。preview 无论是否携带 `update_skill_id` 恒返回 `base_dir`，前端按要求传值即可保证 base_dir 一致不乱 |