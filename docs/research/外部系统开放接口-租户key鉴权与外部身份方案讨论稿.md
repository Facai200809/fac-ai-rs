# 外部系统开放接口 —— 租户 Key 鉴权与外部用户身份方案（讨论稿）

> **状态**：**已定版并建档**（2026-09-28 第三轮 Q1–Q15 结清；第五轮追补 5 项口径，见下）
> **日期**：2026-09-28
> **定位**：本文件为方案定版依据。已按 `/facai-decision` 建档：**ADR-057**（租户 key 鉴权通道与开放进程形态）、**ADR-058**（外部用户身份与影子账号模型）、**ADR-059**（资源详情作用域与列表对齐），`decisions/README.md` 索引已同步。实现计划归 `docs/plans/`。
>
> **决策进展（2026-09-28 第一轮）**
>
> | 议题 | 结论 |
> |---|---|
> | 安全目标 | **管理面接口在公网屏蔽**。威胁模型明确限定为「防外部误用 / 扫描 / 越权访问管理面」，**不含**「防公网进程被攻破后的数据面穿透」 |
> | 部署形态 | **不拆 crate**：在 `gateway` 模块内新增独立进程启动面（新子命令），只挂载开放子集 |
> | 配置裁剪 | **做**（open 进程独立 `config.toml`，不含 `jwt-secret` 等） |
> | DB / Redis 凭据降权 | **不做**（已接受风险，见 §6.4-1） |
> | 管理面屏蔽方式 | **路由层不挂载**（不是中间件过滤）——见 §6.4-1 后「屏蔽方式」小节 |
>
> **决策进展（2026-09-28 第二轮 · 定版轮）**
>
> | 议题 | 结论 | 落点 |
> |---|---|---|
> | **Q1** 调用方形态 | 调用方是**外部平台的后端**（服务端到服务端）；**严禁外部前端直连**。但外部平台后端**不保证与 FacAI 同内网** → 走**公网 HTTPS** | §4-D9、§6.4-2 |
> | **Q3** 外部身份建模 | **影子用户进 `sys_users`**，新增 **`kind`** 列区分来源：`platform` \| `external` | §4-D3、§5.2 |
> | **Q8** ADR 拆分 | **拆两条**：057 通道 / 058 身份模型 | §5.6 |
> | **Q11** 开放子集是否含 `/upload` `/media` | **包含**——外部需要下载产物文件，以保证功能完整性 | §4-D7、§6.4-2 |
>
> **决策进展（2026-09-28 第三轮 · 结清）**
>
> | 议题 | 结论 | 落点 |
> |---|---|---|
> | **Q15** 部署形态 | 取 **B1（同宿主）**，不强制物理隔离。**理由修正**：不是「共库所以无所谓」，而是「共享 `/media` 需求使物理隔离的收益被共享磁盘抵消」 | §6.4-2 |
> | **Q6** 会话标识 | **本平台不存储外部平台的任何会话标识**，只认自己签发的 `conversation_id` → 定 D6-A；`chat_conversations` **不变更**（取消 `external_session_key` 列与唯一索引） | §4-D6、§5.2 |
> | **Q11-a** `/upload` | **确认被外部使用**（无文件能力的智能体不可接受）→ 确认纳入开放子集，此问关闭 | §4-D7 |
> | 可见性隔离 | 逐点核实 5 类校验点：**仅 `View::Detail` 是反例**（须在开放前闭合），其余隔离**均已成立**，无需新建隔离机制 | §2.4 |
> | 对账能力 | `View::List` 的 `user_id` scope 无条件强制（**管理员也不豁免**）→ 现有 API 拉不到全量外部会话，对账需直连 DB | §2.4 |
>
> **决策进展（2026-09-28 第四轮 · 分机分支推演）**
>
> | 议题 | 结论 | 落点 |
> |---|---|---|
> | 分机的进程配对 | 管理员的配对关系**正确**（Redis 与 PG 队列均须按栈配对，且**必须成对**——「分 Redis、共队列」是唯一致命组合） | §6.6 |
> | 分机的净收益 | **为负**：密钥面收敛的收益被「open-worker 必须持有 LLM RSA 私钥 + 共享 workspace」抵消；**Q15 结论不变，仍取 B1 同宿主** | §6.6.4-4、§6.6.5 |
>
> **决策进展（2026-09-28 第五轮 · 建档后追补口径）**
>
> | 议题 | 结论 | 落点 |
> |---|---|---|
> | key 签发接口 | gateway 管理面新增「按租户签发 key」接口：`TenantAdmin` 限本租户、`SuperAdmin` 任意租户；随机串→哈希落库→**明文仅返回一次、不可找回** | ADR-057 决策 13–15 |
> | 详情作用域 | **不论内外网，`Detail` 与 `List` 对齐**（列表可见则详情可见）；原「外部通道另写 handler」的分叉方案**取消** | **ADR-059**（新建） |
> | secret 哈希 | **SHA-256**（`key_id` 索引 + 常量时间比较）；不用 argon2（每请求热路径） | ADR-057 决策 15 |
> | `agent_id` | **支持并强制校验**（同租户 / 未删 / enabled / model_id 非空，复用既有 `validate_agent_binding`）；**外部通道必填**；agent 列表不开放 | ADR-057 决策 17 |
> | `app_id` | **FacAI 生成、随 key 一次性下发**，不由外部自报 | ADR-057 决策 16、ADR-058 决策 4 |
>
> > 本轮之后，**新口径一律直接落入 ADR**（057 / 058 / 059），本文件不再单独追踪，避免与决策存档漂移。
>
> **范围**：只做方案设计，不含实现计划（归 `docs/plans/`）与代码改动。
> **关联决策**：ADR-016（`user_id` 从 auth 取）、ADR-028（`/media` 归属校验）、ADR-031/032/047（agent 归属与绑定）、ADR-033（api-key 非对称加密）、ADR-043/056（策略清单配置化）、ADR-053（文件上传）

---

## 1. 需求与边界

### 1.1 需求原文拆解

| 需求点 | 含义 |
|---|---|
| 接口开放给外部其他系统调用 | FacAI 从「自有前端 + 自身账号体系」扩展为「可被第三方系统集成」 |
| 鉴权不走「登录 → 拿 JWT」 | 外部系统没有 FacAI 账号，无法走 `/auth/login`；且要求服务端到服务端直连，不应每次调用都换取 JWT |
| 走租户 key 的方式 | 一把属于某租户的凭据，直接标识「调用方属于哪个租户」 |
| 用户身份是外部平台的用户身份 | FacAI 不掌握这批用户的账号事实，只接收外部平台声明的用户标识 |
| 在 FacAI 记录这些用户身份 | 外部用户标识需要落库，成为 FacAI 中可被引用的一等身份 |
| 将 conversation 做关联 | 会话必须归属到具体的「外部用户」，而不是只挂在租户上 |

### 1.2 功能点归纳

1. **第二认证通道**：租户 key 鉴权，与既有 JWT 通道并行且互不干扰。
2. **外部身份落库**：外部用户标识 → FacAI 内部身份的映射关系持久化。
3. **身份透传**：请求中的外部用户标识要变成请求上下文里的「当前用户」，且必须沿用既有的多租户隔离与归属校验体系。
4. **会话归属**：`chat_conversations` 归属到该外部用户；同一外部用户的会话不与他人混淆。
5. **调用面可控**：开放哪些接口由 FacAI 决定，不能因为开了外部通道就把管理面（`/user`、`/llm`、`/skill`、`/tenant`）一并暴露。

### 1.3 非目标（本期不做，除非管理员另行要求）

- 不改动既有 JWT 通道的语义与内部前端调用方式。
- 不引入 RBAC 权限表（维持静态三角色模型）。
- 不做外部调用的计量、计费、配额（可作为后续独立决策）。
- 不做 OAuth2 / OIDC 标准授权服务器（若需要，属另一条决策线）。

---

## 2. 现状：可复用的机制与硬约束

### 2.1 认证通道现状（`src/gateway/middleware/`）

```
请求 → jwt_auth（全局层）
        ├─ 命中 PUBLIC_PATHS 前缀 → 放行
        └─ 取 Authorization: Bearer <jwt> → 验签失败 401
                                        → 成功注入 AuthUser 到请求扩展
     → role_auth（全局层）
        └─ 按路径前缀白名单判角色，不足 403
     → handler
```

- 白名单：`PUBLIC_PATHS` = `/auth/login`、`/auth/register`、`/health`、`/swagger-ui`、`/api-docs`。
- 角色路径：`SUPER_ADMIN_PATHS` = `/llm`、`/tenant`；`ADMIN_PATHS` = `/user`、`/group`、`/access-log`、`/agent-log`。
- 中间件是**对整个 Router 加的全局层**（`router.layer(...)`，见 `gateway/router.rs`）。这是本次改造最需要小心的一处结构约束。

### 2.2 身份载体与传递链路

```rust
pub struct AuthUser { pub user_id: i64, pub tenant_id: i64, pub username: String, pub role: UserRole }
```

`AuthUser` → 请求扩展 → `Req.auth()` / `req.auth_opt()` → handler。

**关键性质**：`AuthUser` 是一份**与认证方式无关的身份描述**。JWT 只是产出它的一种方式。这决定了本次改造可以在「不改业务层」的前提下新增第二条通道（见 §4-D3、§5.4）。

### 2.3 数据模型现状（相关部分）

| 表 | 关键列 | 说明 |
|---|---|---|
| `sys_tenants` | `name`, `status` | 根实体，**没有任何密钥字段** |
| `sys_users` | `username`（**全局唯一**）、`password_hash`、`role`、`tenant_id`、`status` | 无区分「平台用户 / 外部身份」的字段 → **本轮定：新增 `kind`**（§5.2） |
| `chat_conversations` | `user_id`、`tenant_id`、`agent_id`、`status`、`artifacts` | 归属靠 `user_id` + `tenant_id` |
| `chat_messages` | `conversation_id`、`tenant_id`、`batch`、`turn` | 无 `user_id` |
| `agent_run_jobs` | `conversation_id`、`user_id`、`tenant_id`、`status` | 有 `user_id` |
| `mem_cold/warm/hot` | `entity_id`、`entity_type` | 记忆按实体归属，外部身份若要用记忆需确认 `entity_id` 取值口径 |

### 2.4 归属校验点清单（改造必须全量覆盖）

| 位置 | 现状校验 | 对「外部会话 ↔ 平台会话」可见性隔离是否成立 |
|---|---|---|
| `chat_run` / `chat_stream`（共用 `validate_conversation_ownership`） | `tenant_id` + `deleted_at` + `user_id` 匹配 | ✅ 成立 |
| `chat_stop` | 同上（内联实现，未复用 helper） | ✅ 成立 |
| `/media/{conversation_id}/{*path}` | 会话归属 + 管理员同租户豁免 | ✅ 成立（外部身份 `role=user`，不命中豁免分支） |
| `/upload/{conversation_id}` | 会话归属 | ✅ 成立 |
| `View::List`（`/conversation/list` 等） | `scope_tenant("tenant_id")` + `scope_user("user_id")`，**无条件强制，管理员也不豁免**（`view.rs` 注释：「强制按当前登录用户 scope（查询参数无法覆盖）」） | ✅ 成立 |
| `View::Detail` / `Update` / `Delete` | **只过滤 `deleted_at`**（`view.rs` Detail 实现仅 `find_by_id(id).filter(deleted_at.is_null())`） | ❌ **不成立**——`auth_scopes` 只被 `List` 消费，Detail/Update/Delete 完全不校验归属。`spec/database-contract.md` §4 记为已知限制，但**对外部通道而言是阻塞项** |

**由此得出一条精确结论**：需求方期望的「gateway 创建的会话在外部通道不可见、反之亦然」**在 5 类校验点上已经成立**（List / chat 系列 / media / upload），**唯独 `View::Detail` 是反例**。所以这不是「需要新建一套隔离机制」，而是「一处既有缺口必须在开放前闭合」——已写入 ADR-057 决策 10 与负面后果 4。

**另一条副作用（影响对账）**：`View::List` 的 `user_id` scope 是**无条件**的，管理员也只看得到自己名下的资源。因此**无法通过现有接口拉取某租户 / 某应用的全量外部会话**用于与外部平台对账——对账需直连数据库，或另开受控的管理端接口。本稿不为此放开 `View::List` 的 scope 语义。

### 2.5 必须遵守的项目红线

- 多租户隔离：`tenant_id` MUST 从 `AuthUser` 取，MUST NOT 来自请求体（`spec/auth-contract.md` §5）。
- 用户身份写入：归属 `user_id` MUST 从 `AuthUser` 取（ADR-016）。
- 无外键约束，关联字段 MUST 建普通索引（`spec/database-contract.md` §6）。
- 新表 / 新接口 / schema 变更属契约级改动，MUST 先经 ADR 建档方可进入计划或编码（`coding-rule` §11）。

---

## 3. 方案总览

一句话：**把「租户 key」做成第二条认证通道，把「外部用户」做成 `sys_users` 空间里的影子身份，两条通道共用同一个 `AuthUser` 出口**。

```
                    ┌──────────────── 内部通道 ────────────────┐
POST /chat ...      │ jwt_auth → AuthUser{本地用户}            │
                    └─────────────────────────────────────────┘
                    ┌──────────────── 外部通道 ────────────────┐
POST /open/v1/chat  │ tenant_key_auth                          │
                    │   1. 校验 X-Tenant-Key → 得到 (tenant_id, app_id)
                    │   2. 解析 X-External-User-Id
                    │   3. 查/建 身份映射 → 影子 user_id
                    │   4. 注入 AuthUser{影子用户, role=User}   │
                    └─────────────────────────────────────────┘
                                   ↓
        既有业务层零认知差异：handler / View / 归属校验 / 隔离全部沿用
```

三个承重点（均已定，见 §4 / §5）：
1. **身份不动主键空间**：外部用户进 `sys_users`（影子行，`kind=external`），`conversation.user_id` 语义不变。
2. **通道用前缀隔离**：外部接口挂独立前缀 `/open/v1` + 独立中间件，不污染既有全局层。
3. **映射表做索引**：`(tenant_id, app_id, external_user_id) → user_id` 的可查索引，支撑幂等开户与审计。

> **部署形态是第四维**，与上述三点正交：外部通道由**独立进程**（`fac open-gateway`）承载，只挂载开放子集，gateway 退守内网。详见 §6。

---

## 4. 关键设计决策点

### D1 — 租户 Key 的形态与粒度

| 选项 | 说明 | 评价 |
|---|---|---|
| A. 每租户一把 key | 最简，租户即调用方 | 无法区分「同一租户下多个外部系统」，轮换影响面大 |
| B. 租户下多把 key（key 附带 `app_id` / 名称） | 一个外部系统一把，可独立启用/禁用/轮换 | **倾向** |
| C. key 全局唯一、不绑租户，调用时另传租户 | 便于多租户 SaaS 场景 | 与「key 即租户凭据」的需求表述相悖，且安全面变大 |

**倾向 B**：`sys_tenant_keys(tenant_id, app_id, key_id, secret_hash, status, ...)`。
`app_id` 同时是外部身份的命名空间前缀（见 D4），也是审计维度。

---

### D2 — Key 的交付与存储

**交付形态**（请求头，二选一）：

| 选项 | 说明 |
|---|---|
| `Authorization: Bearer <key>` | 复用既有头，但会让「同一头两种语义」，中间件判定与排障都更绕 |
| 专用头如 `X-Tenant-Key: <key_id>.<secret>` | **倾向**：与 JWT 通道物理分离，日志/网关规则可分别治理 |

**存储方式**：

| 选项 | 说明 | 评价 |
|---|---|---|
| 只存哈希（argon2 / sha256+盐） | 明文仅创建时一次性展示，不可回读 | **倾向**：本场景只需「验证」 |
| 对称加密可回读 | 管理端可再次查看明文 | 与 ADR-033 的 api-key 场景不同（那是要转发给 LLM 的），此处无回读需求，徒增泄露面 |

**Key 结构倾向**：`<key_id>.<secret>` 两段式——`key_id` 明文可索引（避免全表逐行验哈希），`secret` 只存哈希。

---

### D3 — 外部身份如何建模 ★核心分歧点

| 方案 | 做法 | 优点 | 缺点 |
|---|---|---|---|
| **A. 影子用户** ✅ | 外部身份在 `sys_users` 建一行（`kind=external`、`role=user`、不可登录），`conversation.user_id` 指向它 | 业务层零改动：归属校验、列表 scope、隔离全部天然成立 | 需要给 `sys_users` 加 `kind` 区分；管理端用户列表需过滤 |
| **B. 旁挂身份表** | 新增 `ext_users`，`chat_conversations` 增 `external_user_id`，归属校验分叉 | `sys_users` 保持纯净 | 归属校验、`View::List` scope、`/media`、`/upload`、`chat_stop` 全部要分叉改；两套归属语义长期并存 |
| **C. 不记录身份** | 会话挂租户机器人账号 | 最省事 | 直接违背需求（要求记录外部身份、会话关联） |

**✅ 已定：A（影子用户）**。理由：`AuthUser.user_id` 是全系统归属的唯一锚点，方案 A 让外部身份复用这条锚点，把改造收敛在「认证入口 + 建表」两处；方案 B 把改动扩散到每一个归属校验点，且未来任何新增资源都要记住「外部用户走另一套判定」。

**`kind` 与 `role` 是正交的两个维度**（这是本轮 `kind` 定名后要讲清的一点）：

| 维度 | 取值 | 回答的问题 |
|---|---|---|
| `kind` | `platform` \| `external` | 这个身份**由谁签发**（平台自建账号 / 外部平台声明） |
| `role` | `user` \| `admin` \| `super_admin`（既有 `UserRole`） | 这个身份**有多大权限** |

外部身份恒为 `kind=external` + `role=user`，两个约束各自独立生效：`kind` 管登录禁用与管理端过滤，`role` 管管理面路径拦截。**不要用 `role` 兼职表达「这是外部身份」**——那会让「外部身份」和「低权限」两件事绑死，未来若外部也需要某种管理员角色就只能再拆一次。

配套要求（A 的必要条件）：
- `sys_users` 增列 `kind`（`platform` \| `external`），**默认 `platform`**（存量行自动归类为平台用户）；取值 MUST 由 Rust 枚举约束，不裸传字符串。
- 影子账号 `password_hash` MUST 设为不可校验通过的值，且登录逻辑 MUST **显式按 `kind=external` 拒绝**（双保险，不靠「哈希恰好随机」这一隐式保证）。
- 影子账号 MUST 恒为 `role=user`，永不进管理员路径。

---

### D4 — 身份映射的唯一键与命名空间

- 映射唯一键：`(tenant_id, app_id, external_user_id)`——同一外部用户在不同租户/不同应用下是不同影子身份。
- **坑点**：`sys_users.username` 是**全局唯一**约束（不是 `(tenant_id, username)`）。影子账号必须构造出全局唯一的用户名，如 `ext.{tenant_id}.{app_id}.{external_user_id}`，否则跨租户/跨应用撞名会直接插入失败。
- 备选：把唯一约束改成 `(tenant_id, username)`——属破坏性 schema 变更，**不建议本期做**。

---

### D5 — 身份「开户」时机

| 选项 | 说明 | 评价 |
|---|---|---|
| A. 自动开户（首次调用幂等 upsert） | 集成成本最低 | 外部可无限造身份（脏数据 / 资源滥用）；需配开关与审计 |
| B. 预登记 | 安全 | 集成成本高，与「用户身份由外部平台产生」的动态性冲突 |
| C. 自动开户 + 租户/应用级开关 + 配额 | 折中 | **倾向** |

倾向 C 的落地形态：默认自动开户并记审计日志；`sys_tenant_keys` 上留「是否允许自动开户」开关；配额可作为后续独立决策。并发首调需要防重复建号（唯一索引 + upsert 冲突重查）。

---

### D6 — 会话关联与外部会话锚点 ✅ 已定

需要先确认外部系统期望的会话管理姿势：

| 选项 | 说明 |
|---|---|
| **A. 外部系统自行保存 `conversation_id`，调 FacAI 时带上** ✅ | 最简单，FacAI 无需新增字段 |
| B. 外部系统传自己的 `session_key`，FacAI 做「同 key 复用同一 conversation」的幂等查找/创建 | 外部侧不必感知 FacAI 的 ID，但 FacAI 需在 `chat_conversations` 增可空列（如 `external_session_key`）+ 唯一索引 `(tenant_id, user_id, external_session_key)` |

**✅ 已定：A**。依据（Q6）：**本平台不存储外部平台的任何会话标识，只认自己签发的 `conversation_id` 作为会话唯一标识**。存外部用户标识的目的是后期与外部平台对账、以及为外部用户提供记忆，不包含会话标识。

由此产生的三条推论：

1. **`chat_conversations` 不增列、不加索引**——D6-B 的 `external_session_key` 及其唯一索引整体取消，schema 变更收敛为「新增 2 张表 + `sys_users` 增 `kind`」（见 §5.2）。
2. **会话标识的持久化责任在外部平台侧**。外部平台 MUST 自行保存 `conversation_id`；这是外部集成的硬约定，须写入 ADR-058 决策 9 与 API 契约。
3. **丢 ID 有兜底，风险可控**：外部若丢失 `conversation_id`，可调 `GET /open/v1/conversation/list` 找回自己的会话（该接口按影子用户强制 scope，只会返回该外部用户名下的会话——见 §2.4 的精确结论）。因此 D6-A 不构成「数据不可恢复」的风险。

---

### D7 — 开放范围与路径前缀

| 选项 | 说明 | 评价 |
|---|---|---|
| A. 全量接口对外可用（key 通道贯到主 Router） | 省事 | 外部 key 一旦泄露即触及 `/user`、`/llm`、`/skill`、`/mcp` 等管理面，不可接受 |
| B. 独立前缀 `/open/v1` + 显式白名单子集 | 开放面由代码显式枚举 | **倾向** |

**✅ 已定 B**。开放子集（Q7 + Q11 定案）：

| 端点 | 是否进开放子集 | 备注 |
|---|---|---|
| `POST /conversation/create`、`GET /conversation/list` | ✅ | 会话管理 |
| `GET /conversation/{id}` | ✅（**补齐归属校验后**） | 见下方安全点 |
| `POST /chat`、`GET /chat/stream`、`POST /chat/stop` | ✅ | 对话主链路 |
| `GET /media/{conversation_id}/{*path}` | ✅（**Q11 定：必含**） | 外部需要下载产物文件 |
| `POST /upload/{conversation_id}` | ✅（**Q11-a 定：外部确实使用**） | 与 `/media` 共用 workspace 访问；**确认纳入** |
| `/user`、`/group`、`/tenant`、`/llm`、`/skill`、`/mcp`、访问日志 | ❌ | 管理面，open 进程**不挂载** |

> **安全点（必须处理）**：`View::Detail`（`GET /conversation/{id}`）当前**只校验 `deleted_at`，不校验 `tenant_id` / `user_id`**。在内部通道这是「已知限制」，一旦开放给外部就是**越权读取任意会话**的真实漏洞。开放 `Detail` 前必须补归属校验（或外部通道不复用该 View，改由 handler 显式校验）。
>
> `/media` 与 `/upload` 已具备归属校验（`spec` 记为 ADR-028 / ADR-053），可直接复用；注意 `/media` 里有「管理员同租户豁免」分支——外部身份恒 `role=user`，不会命中该分支，属预期行为。

---

### D8 — 中间件编织方式

| 选项 | 说明 | 评价 |
|---|---|---|
| A. 在 `jwt_auth` 内部按头分叉 | 改动集中在一个文件 | 两种认证语义混在一处，`PUBLIC_PATHS` 也要为外部路径开口子，排障难度上升 |
| B. 独立子 Router + 独立 `tenant_key_auth` 中间件 | 各层互不干扰，开放面在前缀上物理隔离 | **倾向**（需确认 axum 层叠语义：先分别 `.layer()` 再 `merge`，确保 `/open/*` 不落进 `jwt_auth`） |

---

### D9 — 调用方身份声明的信任模型 ✅ 已定

key 只能证明「这是哪个租户的哪个应用」，**不能证明 `external_user_id` 真实属于谁**。三种姿势：

| 选项 | 适用前提 | 风险 |
|---|---|---|
| **A. 裸声明：key + 明文 `external_user_id`** ✅ | 调用方**仅限外部平台服务端**，key 在服务端保管，全程 HTTPS | 持有 key 者可冒充该应用下任意用户；key 泄露即全量沦陷 |
| B. 请求签名（HMAC with secret + timestamp + nonce） | 同 A，但要防篡改 / 防重放 | 集成成本上升 |
| C. 换取短期 user token | **外部系统的前端要直连 FacAI** | 需要新增 token 签发能力 |

**✅ 已定：A**。依据（Q1）：调用方是**外部平台的后端**，**严禁外部前端直连**——所有对外调用由外部平台后端统一发起，FacAI 的开放通道只承载服务端到服务端流量。长期 key 因此无需下发到浏览器/小程序，方案 C 的复杂度（新增 token 签发、SSE query 票据）**整体不需要**。

由此带来三条必须写进 ADR 的配套约束：

1. **「前端直连」是被禁止项，不是被设计项。** FacAI 侧**无法在协议层识别**请求来自后端还是浏览器（都是 HTTPS + 同样的头）。这道约束**靠外部平台的架构承诺**成立，属信任假设，不是技术强制。→ MUST 写入 ADR 的「前提假设」与「负面后果」：若外部平台违约把 key 下发到前端，本方案的安全前提即失效。
2. **补偿控制必须做**：key 是长期凭据且在**公网**上传输（见 §6.4-2）。建议一并纳入：
   - 全程 TLS，禁用明文 HTTP；
   - `sys_tenant_keys` 支持**轮换**（多把并存 → 灰度切 → 禁用旧把），不设计成「一把永不变」；
   - 应用级 **IP 白名单**（外部平台后端出口 IP 有限）作为 A 方案的廉价补偿；
   - 建议加**时间戳 + 可选 nonce**（即 D9-B 的轻量版）——不强制签名，但为防重放留出接口位。
3. **SSE 的 `EventSource` 约束在本方案下不适用**：外部平台后端用自己的 HTTP 客户端消费 `GET /chat/stream`，**可以设置自定义请求头**。若未来真的引入前端直连，才需要重新评估（届时另开决策）。

**已撤销的备选路径**：本稿早前设想的「若含前端直连则必须走 C」，因 Q1 明确禁止前端直连而不再需要。

---

### D10 — 通道来源留痕

`AuthUser` 要不要携带「我是怎么被认证的」？审计（`sys_access_logs`）与排障需要区分 key 通道 / JWT 通道，以及是哪个 `app_id`。

倾向：`AuthUser` 结构保持不动（业务层零认知差异），**另设一个请求扩展**（如 `AuthSource { Jwt | TenantKey { app_id, key_id } }`）供日志层使用。
代价：多一份上下文要透传；收益：业务层免于被认证方式污染。

---

## 5. 推荐方案（默认组合，待确认）

### 5.1 身份与密钥模型

- 一把 key = `(tenant_id, app_id)`，可多把、可禁用、可轮换（新增一把 → 灰度切 → 禁用旧把）。
- 外部用户 = `sys_users` 中的影子行（`kind=external`）+ `ext_user_identities` 映射行。
- 外部身份恒为 `kind=external` + `role=user`，不可登录，不进管理路径。

### 5.2 数据模型草图（概念级，不是实现）

| 表 / 变更 | 用途 | 要点 |
|---|---|---|
| 新表 `sys_tenant_keys` | 租户密钥 | `tenant_id`、`app_id`、`key_id`（唯一）、`secret_hash`、`status`、`expires_at`、`note`；索引 `tenant_id` + `app_id` |
| 新表 `ext_user_identities` | 外部身份映射 | `tenant_id`、`app_id`、`external_user_id`、`user_id`、`display_name`（可空）；唯一 `(tenant_id, app_id, external_user_id)`；索引 `user_id` |
| **`sys_users` 增列 `kind`** | 区分身份来源 | 取值 `platform` \| `external`；**`NOT NULL DEFAULT 'platform'`**（存量行自动归为平台用户，无需数据回填脚本）；取值由 Rust 枚举约束 |

> **`chat_conversations` 不变更**：D6 定 A（本平台不存外部会话标识）→ 原设想的 `external_session_key` 列与其唯一索引**整体取消**。本方案对既有表只做一处变更（`sys_users` 增 `kind`），其余全部是新增表。

### 5.3 外部调用鉴权时序

```
POST /open/v1/chat
  X-Tenant-Key: <key_id>.<secret>
  X-External-User-Id: <外部平台用户标识>
  X-External-Session-Key: <可选>
   ↓ tenant_key_auth
1. 拆 key → 查 sys_tenant_keys by key_id
2. 校验 status / expires_at → 失败 401
3. 验 secret 哈希 → 失败 401
4. 取 (tenant_id, app_id)
5. upsert ext_user_identities → 取 user_id（首次 → 建影子 sys_users 行，用户名带命名空间）
6. 注入 AuthUser{user_id: 影子行, tenant_id, username: 外部标识, role: User}
7. 注入 AuthSource::TenantKey{app_id, key_id}（日志用）
   ↓ handler / View
8. 一切归属校验与隔离沿用既有实现
```

### 5.4 隔离与归属为什么天然成立

- `/chat`、`/chat/stream`、`/chat/stop`、`/media`、`/upload` 的归属校验只依赖 `AuthUser.user_id + tenant_id` → 影子身份直接可过。
- `/conversation/list` 的 `scope_user` + `scope_tenant` → 外部用户只能看到自己的会话。
- 会话创建时 `user_id` / `tenant_id` 从 auth 取（ADR-016）→ 外部**无法**伪造归属。
- 唯一需要新增校验的是 `View::Detail`（见 D7 安全点）。

### 5.5 契约与索引影响面

| 契约 | 影响 |
|---|---|
| `spec/auth-contract.md` | 新增「外部 key 通道」章节：key 结构、校验流程、错误码、身份折算规则、禁止项（外部身份恒 `kind=external` + `role=user`、不得进管理路径）；并明确**平台登录 MUST 拒绝 `kind=external`** |
| `spec/api-contract.md` | `/open/v1` 前缀约定与开放子集清单（含 `/media`、`/upload`）；`/open/v1/conversation/{id}` 的归属校验补充；说明「两个进程、两套监听、两套鉴权、两套 openapi」 |
| `spec/database-contract.md` | 新增 2 张表、`sys_users` 增列、索引清单追加、表清单追加 |
| `spec/migration-contract.md` | 新增迁移登记 |
| `src/gateway/spec_auth.rs` | OpenAPI 鉴权元数据需识别第二种 security scheme（`tenant_key`），否则 Swagger / Doc MCP 会把外部端点误标为 `bearer_jwt` |

### 5.6 ADR 拆分 ✅ 已定：拆两条

**✅ 已定（Q8）：拆两条**，因为二者推翻的原因不同（通道演进 vs 身份建模演进）。

| ADR | 主题 | 承载内容 |
|---|---|---|
| **057** | **租户 key 鉴权通道与开放进程形态** | 第二认证通道（`X-Tenant-Key` 结构 / 存储 / 校验流程）、`/open/v1` 前缀与独立中间件、开放子集清单、独立进程形态（`fac open-gateway`）、配置裁剪、管理面不挂载、`role_auth` 兜底、独立 `node_id`、凭据不降权的负面后果 |
| **058** | **外部用户身份与影子账号模型** | `sys_users.kind`（`platform` \| `external`）、`ext_user_identities` 映射表、唯一键与用户名命名空间、开户时机与幂等、影子账号不可登录、管理端过滤、会话归属复用 `user_id` |

**一条实施顺序约束**：057 是通道、058 是身份，但**通道的中间件依赖身份模型的落地**（`tenant_key_auth` 第 5 步要 upsert 身份映射）。故 ADR 建档可并行，**实现须 058 先于 057**（先有身份表与 `kind` 列，通道才能注入 `AuthUser`）。此约束须写入两条 ADR 的「关联决策」字段，避免实现期顺序颠倒。

> 若 057 在成型后显得过厚（通道 + 部署 + 配置三者叠加），可把其中的**部署形态**单独抽为 059。**当前按拆两条执行**，不预拆第三条。

---

## 6. 部署形态专题：外部通道独立进程

### 6.1 提议

外部通道用**独立进程**承载（不与 gateway 合包），gateway 只在内网监听、不对公网开放端口；公网只暴露外部通道这一个进程。

### 6.2 这个方案真正买到的

| # | 收益 | 说明 |
|---|---|---|
| 1 | **网络暴露面收敛** | 管理面（`/user`、`/llm`、`/skill`、`/tenant`、`/mcp`）在公网物理不可达。这是**纵深防御**——不再依赖「代码里的开放子集白名单写对了」，路由挂错也打不到内部面 |
| 2 | **密钥面收敛** | `AppState` 的字段是可裁剪的：公网进程**不需要** `jwt_secret`、`mcp_secret_key`、`llm_pubkey_pem`、`skills_dir`、`skill_import_staging`。项目已有先例——ADR-033 就是「按进程角色装配密钥」（gateway 只持 RSA 公钥、agent/worker 只持私钥）。**这是「独立进程」相对「单进程双 Router」的独有收益** |
| 3 | 故障与资源隔离 | 外网流量爆发、慢请求、攻击打满 open 进程，内部控制面不受牵连 |
| 4 | 独立治理入口 | 限流 / 审计 / WAF / IP 策略可以只作用在这一个进程上，不必给内网进程也挂一套 |
| 5 | 独立发布节奏 | 对外开放的接口演进可以独立于内部前端发版（同时这也是风险，见 §6.4） |

> 收益 1 与收益 2 是叠加的：前者管「打不到」，后者管「打到了也没用」。只做收益 1 不做收益 2，隔离会在数据面被绕过（§6.4-1）。

### 6.3 没买到的（收益边界，必须讲清楚）

| # | 说明 |
|---|---|
| 1 | **不隔离数据面**。open 进程仍要连同一个 PostgreSQL、同一套 Redis。网络边界不等于数据边界 |
| 2 | **不隔离业务代码**。open 通道跑的是同一批 handler（`gateway::handler::business::*`），产出的会话由同一个 Worker 消费、走同一个 LoopEngine。隔离的是入口，不是业务 |
| 3 | **不降低 `/chat` 的语义复杂度**。会话归属、状态机、并发控制（未收口 job、running 拦截、取消标志）全部依赖 DB/Redis 事实源，跨进程不变 |
| 4 | **不是「代码独立」**。进程独立不代表模块独立——复用 handler 意味着 open 进程仍依赖 gateway 模块的代码（见 §6.4-5） |

### 6.4 成本（按容易被低估的程度排序）

**1）DB / Redis 凭据仍然在公网进程里 —— 【已决定不做降权，风险记录如下】**

公网进程持全库读写凭据，一旦 RCE 就等于直连数据库，网络隔离全部作废。

**这是一个明确被接受的取舍**，理由：目标已收敛为「管理面公网屏蔽」，威胁模型从「防数据面穿透」降级为「防外部误用 / 扫描 / 越权访问管理面」。在此目标下，凭据降权带来的边际收益不值得它带来的梳理成本。

代价边界（需写入 ADR「负面后果」）：

- 网络隔离这道墙**只在「公网进程未被攻破」的前提下有效**。它是概率性防御，不是确定性边界。
- 若未来威胁模型升级（外部调用方变多、承载敏感数据、需要过安全审计），凭据降权会成为必做项——届时按新 ADR 处理，不回头改本条。
- 同理 Redis：SSE 桥需订阅 `agent:stream:*`、`/chat/stop` 需写取消标志，当前一个库一个密码、无细粒度授权，一并接受。

**屏蔽方式（第一轮已定）：靠「不挂载」，不是靠「过滤」**

open 进程的 Router **只 merge 开放子集**，完全不调用 `namespaces()`，管理面（`/user`、`/llm`、`/skill`、`/tenant`、`/mcp`、`/group`、`/access-log`、`/agent-log`）的 handler **在进程内不存在**。

这比「挂载后用中间件 403 掉」更强：

| | 不挂载 | 中间件过滤 |
|---|---|---|
| 公网可达性 | 无该路由 | 有路由，返回 403 |
| 实现误配后果 | 最多是多挂了一个开放端点 | 漏配一条白名单即泄露管理面 |
| 攻击面 | 不存在 | 存在（依赖判定逻辑正确） |
| 404 / 403 差异 | 无 | 403 会泄露「此处存在管理接口」 |

**但建议仍保留 `role_auth`**：外部身份恒为 `role=User`，`role_auth` 在 open 进程里日常不会触发任何 403；它的价值是**对未来挂载误配的兜底**——若后续有人往 open Router 里误挂了管理 Namespace，`role_auth` 会立刻 403 拦住。成本为零，属廉价的失败保护。

**2）文件系统共享 —— 已确认为本期成本，且它是 Q15 的真正决定因素**

原本这是一道「可以绕开」的成本：只要外部子集不含 `/upload` `/media`，或让外部平台后端走内网向 gateway 拉产物，文件系统耦合就归零。

**两条口径把这个「可以绕开」取消了**：

- **Q11 / Q11-a 定「包含 `/media` `/upload`」** → open 进程必须能读写产物文件；
- **Q1 定「外部平台后端不保证与 FacAI 同内网」** → 「外部后端走内网拉 gateway」这条路**不成立**（它到不了内网 gateway）。公网上唯一可达的是 open 进程，产物只能由 open 进程提供。

→ **结论：open 进程必须访问 workspace。这不是可选项。**

**对「部署位置无所谓」这一判断的精确化（重要）**

Q15 的判断是「部署位置无所谓，两台服务器连同一个库也不影响」。这个判断**一半正确、一半要修正**：

| 判断 | 结论 | 说明 |
|---|---|---|
| 「共库不破坏逻辑隔离」 | ✅ **正确** | 会话可见性隔离靠 `user_id` scope 与归属校验实现，与进程是否同机无关。§2.4 已逐点核实：List / chat 系列 / media / upload **均已成立**，唯一的反例是 `View::Detail`（须在开放前闭合，与部署位置无关） |
| 「分开两台服务器不影响」 | ❌ **在 `/media` 上不成立** | 会话可见性确实不受影响，但**产物可见性不由数据库决定，由磁盘决定**。两栈不共享磁盘时，open 进程读不到 Worker 写在另一台机器上的 `conv-{id}/` 目录 —— 这不是"隔离更强"，而是**所有产物下载全部 404 的功能缺失**，直接违背 Q11 |

已核实代码：产物由 `agent`（Worker 进程内，`src/agent/session.rs::derive_workspace`）写入 `config.workspace_root/conv-{id}/`；`/media`（`media.rs`）用 `tokio::fs::read` **直读本地文件系统**，**没有对象存储 / 远端存储的抽象**。所以「分机」不能靠换存储后端解决，只能靠**共享挂载**。

于是两种形态的实际差别是：

| 分支 | 形态 | `/media` 能否工作 | 隔离强度 | 成本 |
|---|---|---|---|---|
| **B1. 同宿主** | open 进程与 gateway / worker 同机，重叠同一本地 `workspace` 目录 | ✅ 能 | 应用层（依赖 `/media` 归属校验） | ≈ 0。现状 gateway 与 worker 已共享同一目录，只是共享方从 2 个变 3 个 |
| **B2. 分机 + 不共享磁盘** | open 进程另起机器，各自本地磁盘 | ❌ **全部 404** | — | 不是隔离，是功能缺失，**不可行** |
| **B2'. 分机 + 共享磁盘**（NFS / 共享卷挂到同一路径） | open 进程另起机器，`workspace` 由共享存储挂载 | ✅ 能 | **与 B1 完全相同**（共享磁盘已经把物理边界穿过） | 中高：共享存储的运维、权限一致性、worker 写一半被读的一致性、`/media` 全量读内存跨 NFS 更吃亏（应同时改流式） |

**关键推论：`/media` 在开放子集内时，物理隔离拿不到额外收益。** 要么不共享磁盘（功能不可用），要么共享磁盘（隔离强度回到应用层，与同宿主等效）。所以「不强制物理隔离」这个结论成立，但**理由不是「共库无所谓」，而是「共享 `/media` 需求下，物理隔离的收益被共享磁盘抵消，白付成本」**。

→ **因此按 B1（同宿主）实现**。若将来出现「放弃公网 `/media`」的新决策（即 Q11 反悔），两栈只需共享 DB + Redis，可真正分机——**Q15 本质上是 Q11 的下游，不是独立的部署偏好**。

**必须注意的安全含义（已写入 ADR-057 负面后果 3）**：文件系统层**没有租户隔离**——`{workspace_root}/conv-{id}/` 对进程内代码是全开的，任何拿到文件路径的代码都能读任意会话产物。因此：

- **`/media` 的归属校验就是产物隔离的唯一防线**，不存在第二道（数据库层不参与文件读取）。
- 已核实的现有防线（可直接复用，本次无需新增）：`tenant_id` 过滤 + `user_id` 归属（管理员豁免）+ **路径越界防护**（`resolve_workspace_path`）+ 扩展名白名单 + 统一 404 不泄露存在性。
- **外部身份的 `role=user` 不命中管理员豁免分支**，这是预期行为，同时也是安全上必要的——若影子账号被赋予任何 admin 角色，它就能跨用户读本租户全部产物。
- 配置裁剪时**必须保留 `agent.workspace`**（open 进程要用它定位产物目录），漏配会导致 `/media` 全 404。

**3）配置裁剪与 `validate()`**

现在是单份 `config.toml`（生产走 `FACAI_CONFIG` 环境变量）。两个进程共用一份，则 `jwt_secret`、`mcp_secret_key`、`private-key-pem` 都会进公网进程内存，收益 2 直接失效。
- 必须为 open 进程准备一份**裁剪版 config.toml**。
- 但 `AppConfig::validate()` 目前强校验 `jwt-secret` 非空等（非法值直接 `exit(1)`），裁剪后启动就会失败 → **配置加载与校验需要支持按进程角色裁剪**，这是一次真实改动，不能顺手带过。

**4）雪花 ID 的 node_id 分配**

open 进程会写库（建影子用户、建会话、写 job），成为新的写库进程角色。
- `init_snowflake_per_role` 目前按子命令角色决定 node_id（ADR-050 的教训：Worker 用偏移 node_id，否则跨进程 ID 碰撞触发 `chat_messages_pkey` 冲突）。
- 新增角色**必须分配独立 node_id**，否则重演 ADR-050 那类主键冲突。

**5）`AppState` 归属与依赖方向**

`AppState` 定义在 `gateway/mod.rs`，handler 也都在 `gateway::handler::business::*`。复用它们意味着新入口模块 `use crate::gateway::...`——入口层**兄弟模块互引**，`AGENTS.md` 的依赖方向红线需要一次裁决。

三种落地方式：

| 形态 | 做法 | 评价 |
|---|---|---|
| **A. 单进程双 Router** | 不分进程；`/open/v1` 子 Router + 反代只放行 `/open/*` | 成本最低，但拿不到收益 2（`jwt_secret` 仍在同一进程），且暴露面正确性依赖「代理规则 + 代码白名单」双重正确 |
| **B. 同二进制 + 新子命令** | `fac open-gateway`，装配逻辑仍写在 `gateway` 模块内（如 `gateway::run_open`），**不新增模块、不新增包** | **✅ 已定（第一轮）**。进程独立（与 `fac gateway` / `fac worker` 同一模式，项目已有 3 个进程同源二进制的先例），零依赖方向问题，复用最大 |
| **C. 独立 crate** | 拆 workspace，抽 `AppState` / `Endpoint` 框架 / 中间件到共享 crate | 架构最干净，成本最高——一次成规模的重构，本期不值 |

> 关键澄清：你要的是「**独立进程**」，不是「独立 crate/包」。本项目已经是「一个二进制 + 多子命令 = 多进程」的形态（gateway / worker / agent 早就各自独立进程），形态 B 天然贴合。

**6）运维面扩大**

多一个进程、多一份配置、多一个 TLS 终结、多一套日志与监控；两个进程发布不同步会造成同一 DB schema 下的**契约漂移**（open 进程还在按旧契约调用）。需要约定发布顺序或做版本对齐。

### 6.5 已定组合与配套加固

**已定（第一轮）**

1. **形态取 B**：`fac open-gateway` 子命令，独立进程、独立端口、独立 `config.toml`；装配逻辑写在 `gateway` 模块内。
2. **配置裁剪 + `validate()` 支持按角色校验**。
3. **DB / Redis 凭据不降权**，风险按 §6.4-1 记录进 ADR「负面后果」。
4. **独立 node_id**，纳入 `init_snowflake_per_role` 的角色表（不做会重演 ADR-050 的主键冲突）。
5. **屏蔽靠不挂载**：open 进程只 merge 开放子集，不调用 `namespaces()`；保留 `role_auth` 作挂载误配兜底。

**已定（第二轮 · 定版轮）**

6. **open 进程是唯一公网入口**（Q1）：外部平台后端经**公网**调用，因此 open 进程必须自带 TLS 终结与独立域名/证书；gateway 保持内网不可达。
7. **`/media` `/upload` 进开放子集**（Q11 + Q11-a）→ open 进程必须与 Worker 访问同一 `workspace_root`。
8. **`sys_users` 增 `kind`（`platform` \| `external`）**（Q3），进 058。
9. **ADR 拆 057 / 058 两条**（Q8），实现顺序 **058 先于 057**（见 §5.6）。

**已定（第三轮 · 定版轮）**

10. **部署形态取 B1（同宿主）**（Q15）：不强制物理隔离。理由见 §6.4-2——**共享 `/media` 需求下物理隔离的收益被共享磁盘抵消**，不是「共库所以无所谓」。
11. **本平台不存储外部平台的任何会话标识**（Q6）→ 定 D6-A，`chat_conversations` **不变更**（原 `external_session_key` 列与其唯一索引取消）。
12. **`/upload` 确认被外部使用**（Q11-a）→ 纳入开放子集，此问关闭。
13. **可见性隔离的唯一反例是 `View::Detail`**（§2.4 逐点核实）：List / chat 系列 / `/media` / `/upload` 的隔离**均已成立**，无需新建隔离机制；`Detail` 的归属校验缺口须在开放前闭合（ADR-057 决策 10）。

**配套加固（成本极低，建议一并纳入）**

| # | 加固项 | 理由 |
|---|---|---|
| 1 | **gateway 内网进程不要绑 `0.0.0.0`**，改绑内网网卡或 `127.0.0.1` | 当前 `[gateway] host = "0.0.0.0"`。若靠防火墙 / 安全组来「不开放端口」，那这道墙就是**运维层单点**——一次误配（安全组回滚、临时放行忘关）即失效。改绑监听地址后，「不开放」成为**代码/配置层的保证**，与防火墙形成双保险。成本一行配置 |
| 2 | open 进程的 openapi **只含开放子集** | 避免对外泄露管理面接口清单；`/swagger-ui`、`/api-docs` 属 `PUBLIC_PATHS` 白名单，需明确在 open 进程是否暴露（若暴露，只暴露开放子集文档对外部集成方是有价值的） |
| 3 | gateway 的 **Doc MCP（ADR-029）只存在于内网进程** | 它是内部工具，不能出现在公网进程 |
| 4 | open 进程需要**自己的健康检查端点** | `/health` 在 `PUBLIC_PATHS` 里，公网进程应有独立的存活探测 |
| 5 | 日志与审计：open 进程的 `sys_access_logs` 记录需带 `app_id` / `external_user_id` | 外部调用必须可追溯（配合 D10 的 `AuthSource`） |
| 6 | 文档侧 | `spec/api-contract.md` / `auth-contract.md` 明确「两个进程、两套监听、两套鉴权、两套 openapi 输出」 |
| 7 | **公网入口的限流与 IP 白名单**（open 进程专属） | key 是长期凭据且走公网，限流与来源 IP 白名单是「裸 key 方案（D9-A）」最主要的补偿控制 |
| 8 | **`agent.workspace` 必须保留在裁剪版 config 中** | `/media` 靠它定位产物目录，漏配即全 404（§6.4-2） |
| 9 | **`/chat/stream` 在公网下的超时与连接治理** | 公网 SSE 长连接比内网脆弱，断连/重连语义与 `chat_stop` 的关系需在实现期确认（属实现细节，不改变本定版结论） |

**已无待定项**：Q1–Q15 全部结清（含 Q11-a）。ADR-057 与 ADR-058 已按 `/facai-decision` 建档，`decisions/README.md` 索引已同步。

### 6.6 分机形态：进程配对与组合矩阵（第四轮讨论）

> 本节回答「**如果一定要分机**，正确的形态是什么」，并给出完整成本清单。
> **本节不改变 Q15 的结论（仍取 B1 同宿主）**，价值在于把「分机」这一分支推理完整固化——将来若出现新条件（合规强制物理隔离、外部调用量与敏感度大幅上升），可直接照此实施，不必重新推演。

**管理员提出的配对提议**

| 服务器 | 进程 | Redis | PG 队列 |
|---|---|---|---|
| A | `worker` + `gateway` | Redis A | 队列 A |
| B | `worker` + `open-gateway` | Redis B | 队列 B |

**判定：Redis 按栈配对 —— 正确；PG 队列按栈配对 —— 正确；但两者必须成对出现。**

#### 6.6.1 为什么 Redis 必须与栈配对（代码依据）

实时通道的全部键都以 `conversation_id` 为维度，且**不存在跨栈的全局状态**：

| 键 | 构造点 | 用途 |
|---|---|---|
| `agent:stream:{cid}` | `shared/redis/publisher.rs::stream_channel`（被 `turn_stream::turn_stream_key` 复用） | 单 turn 事件流（XADD / XREAD） |
| `agent:runmeta:{cid}` | `shared/redis/turn_stream.rs::run_meta_key` | run 元数据（gateway 构造 RUN_STARTED 用） |
| `agent:cancel:{cid}` | `shared/redis/cancel.rs::cancel_key` | 协作式停止标志（ADR-025） |

gateway 的 SSE 桥（`gateway/service/sse.rs::create_agui_sse_stream`）只从**它自己连的那个 Redis 池**订 `agent:stream:{cid}`，且是**精确到 conversation_id、非通配**的订阅；worker 侧由 `RedisStreamSink` 把事件 XADD 到**它自己连的那个 Redis**。

→ **worker 与它的 SSE 消费端必须连同一 Redis 实例**，否则事件写了却读不到。这正是「worker 跟着自己的 gateway / open 走」分组的依据。

→ Redis 分实例**无技术障碍**：键全为 conversation 维度、无通配订阅依赖、无全局队列；`[redis]` 本就是单实例配置（host / port / password / db），两栈各持一份 config 即为两个实例，**零代码改造**。

#### 6.6.2 组合矩阵（关键结论）

| Redis | PG 队列 | 后果 | 评价 |
|---|---|---|---|
| 共用 | 共用 | 功能通（即现状）。job 由哪台机执行不确定；公网与内网事件流共享同一 Redis（单点 + 流量耦合） | ✅ 可用，隔离最弱 |
| 共用 | 分开 | 功能通，且 job 归属确定 | ✅ 可用 |
| **分开** | **共用** | ❌ **致命**：job 无来源过滤，可能被对侧 worker 领走 → 对侧 worker 把事件 XADD 到**对侧 Redis** → 本侧 SSE 只订**本侧 Redis** → 本侧连接长挂、turn 永不收尾 | ❌ **禁止** |
| **分开** | **分开** | ✅ 配对自洽，故障域与流量完全隔离 | ✅ **管理员提议的形态**，隔离最彻底 |

**「分开 Redis、共用队列」是唯一不可接受的组合。** 且它的失败模式不是「会话串了」这类可察觉的错，而是**静默挂死**——排查成本远高于它省下的改造量。

代码依据（`worker/job.rs::claim_pending_job`）：

```sql
UPDATE agent_run_jobs SET status = 'claimed', claimed_at = $1, updated_at = $1
WHERE id = (
    SELECT id FROM agent_run_jobs
    WHERE status = 'pending' AND deleted_at IS NULL
    ORDER BY created_at ASC
    LIMIT 1 FOR UPDATE SKIP LOCKED
)
```

`SKIP LOCKED` 只保证「多个 worker 不抢同一行」，**不区分队列归属**——任何 worker 都会领任何 pending job，表中也**没有任何可表达队列归属的列**。

#### 6.6.3 「PG 队列 A / B」的两种实现

| 实现 | 做法 | 成本 | 评价 |
|---|---|---|---|
| **1. 逻辑队列（同一库 + 队列列）** | `agent_run_jobs` 与 `skill_import_jobs` 各增一列 `channel`（`internal` \| `open`，与 ADR-057 D10 的 `AuthSource` 同概念）；claim SQL 增 `AND channel = $2`；worker 按角色传值 | 两处迁移 + 两处 SQL + 一个 worker 配置项 | **推荐**。保留单一 DB，「外部身份记录在 FacAI」的语义不变；会话隔离仍由既有 `user_id` scope 承担（已逐点核实成立，见 §2.4） |
| 2. 物理库（两套 PG） | 两库各跑一遍 migration；租户 / 机器人绑定 / 租户 key / 影子用户数据两库各自维护 | 两套备份、两套 schema 版本、两套数据初始化 | 真物理隔离，但把「外部身份记录在 FacAI」变成「记录在 B 库」，跨库对账与统一记忆锚点消失；仅当合规硬性要求时选 |

> 上一轮 Q15 的「共库不影响」口径对应**实现 1**。字面上的「PG 队列 A/B」若指两个库，性质就从「队列分流」变成「数据分家」，成本量级不同——须先明确是哪一个。
> 附带收益：`agent_run_jobs` 已含 `tenant_id` / `user_id` / `conversation_id`，实现 1 的 `channel` 列与 ADR-057 D10 的通道留痕概念天然对齐，不引入新语义。

#### 6.6.4 分机新暴露的四项连带成本

| # | 项 | 依据 / 后果 |
|---|---|---|
| 1 | **`skill_import_jobs` 必须一起分** | worker 主循环是「先领 run job、再领 skill 导入 job」（`worker/mod.rs:75-92`）。open 栈不含 `/skill`，其 worker **不应领**技能导入任务；只分 `agent_run_jobs` 会让 open worker 领到内网发起的导入 job 并失败 |
| 2 | **雪花 `node_id` 必须为 open-worker 单独偏移** | `init_snowflake_per_role`（`cli/mod.rs:106`）现仅区分 `Worker`（`node_id + 8`）与其余。两栈 worker 若都落 `Commands::Worker` 分支且**共用同一 DB**，即重演 ADR-050 的 `chat_messages_pkey` 主键冲突。**注意：该冲突源于共用 DB 的 ID 空间，与是否共用机器无关** |
| 3 | **A / B 必须共享 `agent.workspace` 同一路径** | `/media` 用 `tokio::fs::read` 读**本地盘**、无对象存储抽象（`gateway/handler/business/media.rs`）。不共享 → `/media` 全 404（违背 Q11 功能完整性）；共享（NFS）→ 物理边界被穿，隔离强度回落到与同宿主相同（§6.4-2） |
| 4 | **LLM RSA 私钥必须复制到公网机**（本轮最反直觉的发现） | ADR-033：`agent` / `worker`（读侧）持 `llm.private-key-pem` 解密端点 api-key（`shared/config/loader.rs:30`）。**agent loop 由 worker 进程执行，故 open-worker 必须持私钥**。同宿主时私钥本来就在该机上；**分机却把能解密全租户 api-key 的私钥复制到了公网机**——私钥份数由 1 变 2，暴露面翻倍 |

> **第 4 项修正了 §6.2 中「密钥面收敛」这一收益的适用范围**：它只对 `open-gateway`（HTTP 入口，不需要 `jwt-secret` / 私钥）成立，**对 `open-worker` 不成立**。而只要 `/media` `/upload` 在开放子集内，open-worker 就必须与 open-gateway 同机（共享 workspace），分机便无法「只搬 gateway 不搬 worker」——**「独立进程的独有收益」在分机形态下被抵消**。

#### 6.6.5 结论

1. **管理员的配对关系正确**：Redis 与 PG 队列都须按栈配对，且**必须成对**；§6.6.2 矩阵第 3 行（分 Redis、共队列）是唯一禁止组合。
2. **但分机在既定威胁模型下净收益为负**：
   - 收益仅为「管理面在公网不可达」——而**同宿主 + 独立端口 + 绑内网网卡已能达成**（§6.5 加固项 1），无需分机。
   - 成本为：私钥外扩（§6.6.4-4）、全库 DB 凭据外扩（Q12 已定不降权）、NFS / 共享卷、双份配置与运维、队列拆分与 node_id 改造。
3. **结论维持 Q15 = B1 同宿主**。§6.6 作为「分机分支」的完整形态存档；条件变化时可直接实施。

---

## 7. 待拍板问题清单

| 编号 | 问题 | 结论 |
|---|---|---|
| Q1 | 调用方是外部平台**服务端**，还是包含**前端直连**？ | **✅ 已定：仅外部平台后端**，严禁外部前端直连；不保证与 FacAI 同内网 → 走公网 HTTPS（§4-D9） |
| Q2 | key 粒度：租户一把，还是租户下按外部应用多把？ | **✅ 按外部应用多把**（D1-B），采用默认 |
| Q3 | 外部身份建模走影子用户（A）还是旁挂表（B）？ | **✅ 已定：影子用户（D3-A）**，`sys_users` 增 `kind`（§5.2） |
| Q4 | 同一外部用户标识是否可能跨租户出现？ | **✅ 按 `(tenant_id, app_id, external_user_id)` 隔离**，视为不同身份，采用默认 |
| Q5 | 是否允许自动开户？是否需要先做配额 / 限流？ | **✅ 允许自动开户 + 应用级开关**；配额后置，采用默认 |
| Q6 | 外部系统是否要求「自己传 session_key 映射同一会话」？ | **✅ 已定：不做**——本平台不存外部会话标识，只认自己的 `conversation_id`（D6-A）；`chat_conversations` 不变更 |
| Q7 | 开放子集范围是否就是 D7 列出的端点？ | **✅ 采用默认**（§4-D7）；`Detail` 补齐归属校验后再开放 |
| Q8 | ADR 拆两条还是合一条？ | **✅ 已定：拆两条**（057 通道 / 058 身份，§5.6） |
| Q9 | 外部用户能否使用记忆（`mem_*`）？`entity_id` 取什么口径？ | **✅ 本期不开放**记忆接口，采用默认 |
| Q10 | 影子账号是否需要出现在管理端用户列表？ | **✅ 默认过滤掉**——改为「只列 `kind=platform`」（随 Q3 的字段定名调整；原表述 `user_type=local` 作废） |
| Q11 | 外部子集一期是否包含 `/upload` 与 `/media`？ | **✅ 已定：包含**——外部需下载产物文件以保证功能完整性（→ §6.4-2 文件系统耦合成为本期成本） |
| Q12 | 是否给 open 进程独立 DB 角色（按表授权）？ | **✅ 已定：不做**（风险见 §6.4-1） |
| Q13 | 部署形态取「同二进制新子命令」还是「独立 crate」？ | **✅ 已定：同二进制新子命令**（`fac open-gateway`），不拆 crate |
| Q14 | 是否接受为 open 进程单独维护裁剪版 `config.toml` 并改造 `validate()`？ | **✅ 已定：做** |
| **Q15** | **open 进程部署在「同宿主」还是「独立主机 / DMZ」？** | **✅ 已定：B1 同宿主**，不强制物理隔离（§6.4-2：共享 `/media` 需求使物理隔离收益被共享磁盘抵消）；**分机分支的完整形态与成本见 §6.6** |
| **Q11-a** | `/upload` 是否真被外部使用？（`/media` 已确定必含） | **✅ 已定：确认使用**，纳入开放子集 |

> **Q1–Q15 全部结清，无开放项**。Q2 / Q4 / Q5 / Q7 / Q9 / Q10 采用默认值（管理员未提出异议）。全部结论已写入 ADR-057 与 ADR-058。

---

## 8. 后续路径

1. **✅ 已定版并建档**（2026-09-28 第三轮）：Q1–Q15 全部结清（含 Q11-a）。
2. **✅ 已完成**：`/facai-decision` 建档 **ADR-057**（`decisions/057-tenant-key-open-channel.md`）与 **ADR-058**（`decisions/058-external-user-identity.md`），`decisions/README.md` 索引已追加两行。
3. **下一步**：`/facai-plan` 出实现计划 → 编码 → 同步 `spec/` 契约（`auth-contract` / `api-contract` / `database-contract` / `migration-contract` 四个受影响文件）→ selfcheck 自检。

**实现顺序约束（不得颠倒）**：**ADR-058 先于 ADR-057**。通道中间件在注入 `AuthUser` 前要 upsert 身份映射，依赖 `sys_users.kind` 列与 `ext_user_identities` 表已落地。两条 ADR 已互相登记此约束。

> 按 `coding-rule` §11，未建档的决策不得进入计划或编码阶段。截至本行，建档已完成，可进入 `/facai-plan`。
