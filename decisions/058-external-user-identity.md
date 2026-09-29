# ADR-058：外部用户身份与影子账号模型

> **状态**：Accepted
> **日期**：2026-09-28
> **关联决策**：ADR-016（`user_id` 从 auth 取）、ADR-057（租户 key 鉴权通道与开放进程形态）、ADR-048（用户消息收到即落盘）
> **实现顺序**：**本决策先于 ADR-057**——通道中间件在注入 `AuthUser` 前要 upsert 身份映射，依赖本决策的 `kind` 列与映射表已落地
> **方案依据**：`docs/research/外部系统开放接口-租户key鉴权与外部身份方案讨论稿.md`

---

## 背景与问题

外部平台调用 FacAI 时，会声明**它自己的用户身份**。FacAI 不掌握这批账号的事实（密码、注册、状态全在外部平台侧），但必须：

1. 把这些外部用户标识**在 FacAI 落库**，使其成为可被引用的身份；
2. 把 `chat_conversations` 归属到具体的**外部用户**，而不是只挂在租户上；
3. 沿用既有的多租户隔离与归属校验体系，**不为外部用户新开一套判定路径**；
4. 为将来的**对账**（与外部平台核对调用记录）与**用户记忆**预留身份锚点。

现状约束：

1. **`AuthUser { user_id, tenant_id, username, role }` 与认证方式解耦**。业务层的归属校验、`View::List` 的强制 scope、`/media` / `/upload` 的归属判定，全部只认 `user_id + tenant_id`。
2. **`sys_users.username` 是全局唯一**（不是 `(tenant_id, username)`）。
3. **`sys_users` 没有区分「平台用户 / 外部身份」的字段**：现有列为 `username`、`password_hash`、`role`、`email`、`phone`、`display_name`、`group_id`、`status`。
4. **全库无外键约束**，关联字段须自建普通索引。
5. **记忆表按实体归属**：`mem_*` 用 `entity_id` + `entity_type`，约定 `entity_type = "user"` 关联 `sys_users.id`。

## 决策

1. **外部身份 = `sys_users` 中的影子行**。外部用户首次出现时在 `sys_users` 建一行，`chat_conversations.user_id` 指向它，**`conversation.user_id` 的语义不变**。

2. **`sys_users` 增列 `kind`**，取值 `platform` | `external`，**`NOT NULL DEFAULT 'platform'`**（存量行自动归类，无需数据回填脚本）。取值由 Rust 枚举约束，不接受裸字符串。

3. **`kind` 与 `role` 是正交的两个维度，`role` 不得兼职表达身份来源**：

   | 维度 | 取值 | 回答的问题 |
   |---|---|---|
   | `kind` | `platform` \| `external` | 这个身份**由谁签发** |
   | `role` | `user` \| `tenant_admin` \| `super_admin` | 这个身份**权限多大** |

   外部身份恒为 `kind = external` + `role = user`。两条约束各自独立生效：`kind` 管登录禁用与管理端可见性，`role` 管管理面路径拦截。

   > `role` 取值以 `src/shared/schema/system.rs` 的 `UserRole` 枚举为准（数据库存 snake_case 字符串 `super_admin` / `tenant_admin` / `user`），**不接受裸字符串**。

4. **新增映射表 `ext_user_identities`**，承载「外部标识 → 内部影子身份」的可查索引：

   | 列 | 说明 |
   |---|---|
   | `tenant_id` | 归属租户 |
   | `app_id` | 外部应用（与 ADR-057 的 key 粒度一致；**由 FacAI 生成并随 key 一次性下发**，不由外部自报——见 ADR-057 决策 16） |
   | `external_user_id` | 外部平台声明的用户标识 |
   | `user_id` | 指向 `sys_users.id` 的影子行 |
   | `display_name` | 可空，展示用 |

   唯一键 `(tenant_id, app_id, external_user_id)`；另建 `user_id` 普通索引。

5. **同一外部标识在不同租户 / 不同应用下视为不同身份**（由决策 4 的唯一键表达），不假设其全局性。

6. **影子账号的不可登录性是显式约束**：`password_hash` 置为不可校验通过的值，同时**登录逻辑 MUST 按 `kind = external` 显式拒绝**——不依赖「哈希恰好随机」这一隐式保证。

7. **开户时机：自动开户**（首次调用幂等 upsert，并发首调以唯一索引 + 冲突重查保证只建一行），并在应用级提供开关；计量 / 配额后置为独立决策。

8. **影子账号用户名使用全局唯一命名空间**：`ext.{tenant_id}.{app_id}.{external_user_id}`。**不改动 `sys_users.username` 的唯一约束**。

9. **本平台不存储外部平台的任何会话标识**。`conversation_id` 是会话的唯一标识；外部平台**必须自行持久化**它。外部若丢失 ID，兜底路径是调用 `GET /conversation/list`（按影子用户强制 scope）找回自己的会话。

10. **管理端用户列表默认隐藏外部身份**（只列 `kind = platform`），避免影子账号污染管理视图。

11. **本期不开放记忆相关接口**，但影子 `user_id` 即为将来记忆能力的锚点：可直接作为 `entity_type = "user"` 的实体身份使用，无需再次建模。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---|---|---|---|
| **A. 影子用户**（外部身份在 `sys_users` 建行） | 业务层**零改动**：归属校验、`View::List` scope、多租户隔离、`/media` / `/upload` 全部天然成立；改造收敛在「认证入口 + 建表」两处 | `sys_users` 需加来源区分列；管理端列表需过滤；影子行是真实用户行 | **采纳** |
| B. 旁挂身份表（`chat_conversations` 增外部用户列，归属校验分叉） | `sys_users` 保持纯净 | 归属校验、`View::List` scope、`/media`、`/upload`、`chat_stop` 全部要分叉改；两套归属语义长期并存；未来每新增一类资源都要重记「外部用户走另一套判定」 | 放弃 |
| C. 不记录身份（会话挂租户机器人账号） | 最省事 | 直接违背需求（要求记录外部身份、会话关联）；对账与记忆失去锚点 | 放弃 |
| 复用 `role` 表达「这是外部身份」 | 少一列 | 把「身份来源」与「权限等级」绑死；未来若外部也需要某种管理员角色，只能再拆一次 | 放弃 |
| 把 `username` 唯一约束改为 `(tenant_id, username)` | 命名更自然 | 破坏性 schema 变更，影响存量语义与既有唯一依赖 | 放弃（本期） |

## 理由

1. **`AuthUser.user_id` 是全系统归属的唯一锚点，方案 A 让外部身份复用它**。这是「业务层零改动」的唯一来源：既然归属、隔离、scope 全部只认 `user_id + tenant_id`，只要外部身份也产出一个 `user_id`，所有既有校验自动成立——不需要在每一个校验点增加分支。
2. **改造面决定长期成本**。A 收敛在两处（认证入口 + 建表），B 扩散到十几个校验点，且扩散是**永久性**的：未来任何新增资源都要重新判断「外部用户该走哪套判定」。
3. **`kind` 独立成列而非复用 `role`，是为了保住两个维度的独立性**。身份来源与权限等级会各自演进（外部身份将来可能需要受限的某种角色），绑死会在下一步被迫再拆。
4. **`NOT NULL DEFAULT 'platform'` 让 schema 变更是无数据迁移的**，存量行自动归类，降低上线风险。
5. **显式拒绝登录优于依赖哈希随机性**。影子账号的密码哈希只要"碰巧"可校验就是越权入口；把 `kind = external` 的拒绝写成一条显式规则，是确定性保证。
6. **不存储外部会话标识是需求方的明确原则**，同时这也简化了 schema（不需要在 `chat_conversations` 增列与唯一索引），并把「会话标识归属」的责任边界画清楚：`conversation_id` 由 FacAI 签发并由外部平台持久化。
7. **影子身份天然是记忆锚点**，因为记忆表已按 `entity_type = "user"` 关联 `sys_users.id`——不需要为外部用户另建实体体系。

## 正面后果

- 外部用户成为 FacAI 内部的**一等身份**：会话归属、列表隔离、产物归属、审计全部复用既有机制，无分叉路径。
- `chat_conversations.user_id` 语义不变，既有查询、迁移与对账逻辑不受影响。
- 具备**对账基础**：由 `(tenant_id, app_id, external_user_id) → user_id → conversations` 可还原「哪个外部应用的哪个用户发起了哪些会话」。
- 具备**记忆锚点**：影子 `user_id` 可直接用于将来的用户级记忆，无需二次建模。
- 与 ADR-057 的通道决策解耦：将来若换身份建模方式，不必推翻通道决策（反之亦然）。

## 负面后果与缓解

**1）影子账号是真实 `sys_users` 行，任何"遍历用户"的能力都可能波及它。**
包括但不限于：用户列表、按角色授权、批量操作、导出。

- 缓解：`kind` 显式校验 + 登录按 `kind = external` 显式拒绝 + 管理端列表默认过滤 `kind = platform`；外部身份恒 `role = user`，永不进管理路径。
- 注意：`role = user` 这条同时是 ADR-057 的安全前提——一旦影子账号获得任何管理角色（`tenant_admin` / `super_admin`），就会命中 `/media` 的管理员豁免分支，可跨用户读取本租户全部产物。

**2）自动开户可能被用于制造脏数据 / 资源滥用。**
持有 key 的一方可以声明任意 `external_user_id`，从而无上限地创建影子身份。

- 缓解：应用级「是否允许自动开户」开关；开户写入审计；并发首调用唯一索引 + upsert 冲突重查防重复建号。
- 后置：计量与配额属独立决策，本期不做。

**3）`username` 全局唯一带来的命名约束。**
影子用户名必须构造出全局唯一值（`ext.{tenant_id}.{app_id}.{external_user_id}`），否则跨租户 / 跨应用撞名会直接插入失败。

- 缓解：命名空间前缀本身即保证；同时**不改动唯一约束**，避免破坏性 schema 变更。
- 残留风险：若外部平台允许 `external_user_id` 变更或含特殊字符，命名空间需在实现期做规范化（属实现细节，归 `docs/plans/`）。

**4）对账能力受现有 API 的强制 scope 限制。**
`View::List` 对 `user_id` 的 scope 是**无条件强制**的（连管理员也不豁免），因此**无法通过现有接口拉取某租户或某应用的全量外部会话**用于对账。

- 缓解：对账场景直连数据库，或在后续决策中新增受控的管理端对账接口。**本决策不为此放开 `View::List` 的 scope 语义。**

**5）管理端视图的过滤是"记得做"的约束，不是机制保证。**
影子账号若被列进管理端用户列表，会污染管理视图。

- 缓解：在 `spec/database-contract.md` / `spec/api-contract.md` 的查询约定中显式登记「管理端用户列表须过滤 `kind = platform`」。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-28 | 初次建档（依据 `docs/research/外部系统开放接口-租户key鉴权与外部身份方案讨论稿.md` 定版稿） |
| 2026-09-28 | 勘误：决策 3 的 `role` 取值清单修正为 `user` / `tenant_admin` / `super_admin`（原写 `admin`，与 `src/shared/schema/system.rs` 的 `UserRole` 枚举不符） |
| 2026-09-28 | 补注：决策 4 明确 `app_id` 的产出方式（FacAI 生成、随 key 一次性下发，ADR-057 决策 16） |
