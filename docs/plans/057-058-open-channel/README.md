# 057–058 对外开放通道（外部用户身份 + 租户 key 鉴权）

> 依据：[ADR-057](../../../decisions/057-tenant-key-open-channel.md)（租户 key 鉴权通道与开放进程形态）+ [ADR-058](../../../decisions/058-external-user-identity.md)（外部用户身份与影子账号模型）
> 覆盖：**ADR-058 全部决策（1–11）+ ADR-057 全部决策（1–17）**，一份计划两条 ADR 分两阶段落地（先例：`24-llm-resource-db` 覆盖 ADR-031/032/033）。
> 不包含：ADR-059（作用域对齐，批一，已实施）；计量与配额（ADR-058 负面后果 2 明确后置）；`agent` 列举接口对外开放（ADR-057 决策 17 明确本期不开放）；`/media` 管理员豁免的统一（ADR-059 负面后果 2 明确接受）；**open-worker 形态**（ADR-057 决策 7 明确 open 进程不含 worker 角色）。

> ⚠️ **前置条件（红线）**：本计划依据已 Accepted 的 ADR-057 / ADR-058，且均已在 `decisions/README.md` 索引登记；`/facai-decision` 建档先于计划（`coding-rule.md` §11）。计划本身即为建档后的执行依据，实施前无需再建档。

> ⚠️ **外部前置（硬依赖）**：`GET /open/v1/conversation/{id}` 的开放以 **ADR-059 已上线**为条件（ADR-057 决策 10）。批一已实施完毕，本计划步骤 07 挂载该端点前须确认批一已合入主干。

> ⚠️ **决策登记待办**：本计划实施完成后需回填两处 ADR 交叉引用（见步骤 09 移交项）。

> ⚠️ **架构前提（声明，ADR-057 负面后果 2）**：开放通道**仅面向外部平台的后端调用**——若由浏览器 /
> 移动端直连，租户 key 与 secret 即等同于对该平台的全体终端用户公开。此条是实现层的**前提假设**，
> 本期无机制强制（无 IP 白名单、无请求签名），故对外明示于
> [`open-channel-integration-guide.md`](../../external/open-channel-integration-guide.md) 的 §〇 前提 1 与 §七
> 「必须由你方后端调用」。**不再要求外部接入方书面确认**（2026-09-29 裁定）。

---

## 目标

让**没有 FacAI 账号**的外部平台后端，凭一把租户级 key 直接调用 FacAI 的会话与对话主链路，同时把外部平台自己的用户身份在 FacAI 落库为**影子账号**，使会话归属、列表隔离、产物归属、审计全部复用既有机制——**业务层零改动**。

**验证命令**：

```bash
cargo check
cargo test --lib

# 迁移（新增 2 张表 + 1 列）
cargo run -- migration

# 活体集成（需 PostgreSQL + Redis，用例默认 #[ignore]）
# --test-threads=1 是**必需**而非性能取舍：两个套件的夹具都会整租户 / 整 (tenant, app_id, ext_id)
# 物理清空数据以保证可重复运行，并行跑会让用例互相删掉对方刚建的行。
cargo test --lib -- integration::external_identity --ignored --nocapture --test-threads=1
cargo test --lib -- integration::open_channel_smoke --ignored --nocapture --test-threads=1

# 双进程联调（同宿主，共享 workspace 与 DB/Redis）
cargo run -- gateway          # 内网面（8080）
cargo run -- open-gateway     # 公网面（独立端口 + 独立裁剪配置）

# 静态 + 契约一致性自检
bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh
```

**验收不变量**（可陈述、可测试）：

> 1. 持 `(tenant_id, app_id)` key 的外部平台后端，携带 `X-External-User-Id` 调用开放子集，**只能看到该外部标识名下的会话**——与内部 JWT 通道的隔离由 **ADR-059 的作用域**保证，open 通道**不新增任何归属判定路径**。
> 2. open 进程**不挂载**管理面任何路由（`/user`、`/llm`、`/skill`、`/tenant`、`/mcp`、`/group`、`/app-key`、访问日志），且**不持有** `jwt-secret`。
> 3. 开放子集**只有 8 类端点**，在代码里可一眼枚举（见步骤 07）。

## 架构总览

```
新增文件
├── src/gateway/identity.rs                        ← 外部身份解析 + 影子账号幂等开户（阶段 1 核心）
├── src/gateway/middleware/tenant_key.rs           ← X-Tenant-Key 鉴权中间件（阶段 2 核心）
├── src/gateway/handler/business/app_key.rs        ← 租户 key 管理 Namespace（/app-key，管理面）
├── src/cli/open_gateway.rs                        ← fac open-gateway 子命令入口（纯 clap 转发）
├── src/migration/m20260928_000001_external_user_identities.rs
├── src/migration/m20260928_000002_tenant_keys.rs
├── deploy/config.open.toml.example                 ← open 进程裁剪版配置模板
├── docs/external/open-channel-integration-guide.md ← 外部平台接入指引（交付物）
└── src/test/{unit,integration}/...                ← 见步骤 01 / 05 / 06 / 07 各步

改造文件
├── src/shared/config/loader.rs        ← ProcessRole 枚举 + validate_for(role)；jwt-secret 可选化；新增两开关
├── src/shared/models/system.rs        ← sys_users.kind 列；新增 ext_user_identities / sys_tenant_keys 两个 entity
├── src/shared/schema/system.rs        ← UserKind 枚举；User DTO +kind；新增外部身份与 key 的 DTO
├── src/gateway/mod.rs                 ← AppState.jwt_secret 可选化；新增 run_open(cfg)
├── src/gateway/router.rs              ← RouterAssembly 参数化；build_router_with；build_open_router
├── src/gateway/handler/namespace.rs   ← Namespace::only()（端点子集过滤）
├── src/gateway/handler/endpoint.rs    ← EndpointRegister / EndpointDoc 暴露 route_path / route_method
├── src/gateway/handler/business/auth.rs   ← 登录显式拒绝 kind=external
├── src/gateway/handler/business/user.rs   ← 管理端列表过滤 kind=platform
├── src/gateway/middleware/auth.rs     ← ADMIN_PATHS 增 /app-key
├── src/cli/mod.rs                     ← OpenGateway 子命令 + 角色映射 + snowflake node 偏移
├── src/cli/gen_doc.rs                 ← --profile open|full
├── src/migration/mod.rs               ← 注册两个迁移
├── src/gateway/handler/business/mod.rs / middleware/mod.rs / cli/mod.rs  ← 子模块登记
└── spec/{auth,api,database,migration}-contract.md + DEPLOYMENT.md  ← 契约同步（步骤 08）
```

**两阶段边界**（与 ADR 一一对应）：

```
阶段 1（ADR-058）  身份与 schema：sys_users.kind + ext_user_identities + 影子账号开户 + 登录拒绝 + 管理端隐藏
                   ── 落地后：内部通道完全不受影响，open 通道尚未存在
阶段 2（ADR-057）  通道与进程：装配参数化 + 配置按角色裁剪 + sys_tenant_keys + tenant_key_auth
                   + key 管理 + fac open-gateway + /open/v1 开放子集
                   ── 落地后：对外开放面成立
```

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 01 | `01-identity-schema.md` | `UserKind` 枚举 + `sys_users.kind` 列；`ext_user_identities` entity + 迁移 + 索引 | 无 |
| 02 | `02-shadow-account.md` | `gateway/identity.rs`：影子用户名构造、标识规范化、幂等开户；登录拒绝 `kind=external`；管理端列表过滤 | 01 |
| 03 | `03-router-parameterization.md` | `RouterAssembly` 参数化装配；`Namespace::only()`；multipart 路由拆分；OpenAPI 子集 | 无 |
| 04 | `04-config-role-profile.md` | `ProcessRole` + `validate_for(role)`；`jwt-secret` 可选化；`AppState.jwt_secret: Option<String>` | 无 |
| 05 | `05-tenant-key-auth.md` | `sys_tenant_keys` entity + 迁移；key 生成/哈希/常量时间校验；`tenant_key_auth` 中间件 | 01、02、04 |
| 06 | `06-key-management.md` | `/app-key` 管理 Namespace（签发 / 列表 / 启用 / 禁用）；`ADMIN_PATHS` 登记；审计日志 | 05 |
| 07 | `07-open-gateway.md` | `fac open-gateway` 子命令；`build_open_router`；开放子集 8 端点；独立健康检查；snowflake node 偏移；裁剪配置模板 | 03、05 |
| 08 | `08-contract-sync.md` | 同步 `spec/{auth,api,database,migration}-contract.md`、`DEPLOYMENT.md`；新增外部接入指引 | 01–07 |
| 09 | `09-acceptance-selfcheck.md` | 全量验收清单 + selfcheck + 发布顺序 + 未做项移交 | 01–08 |

## 依赖关系图

```
阶段 1       01 ──▶ 02 ──┐
                         │
阶段 2       03 ─────────┼──▶ 07 ──▶ 08 ──▶ 09
             04 ──▶ 05 ──┴─┬─▶ 06 ──┘
                           │
                        （05 依赖 01、02、04）
```

- `03` 与 `04` **可并行**，与 `01` / `02` 亦无依赖（阶段 2 的三块基础设施互不触碰）。
- `05` 是本计划的**汇聚点**：依赖 01（表）、02（开户逻辑）、04（AppState 裁剪后的字段形态），三条都必须先落地。
- `06` 与 `07` **可并行**（06 在管理面、07 在公网面），但都依赖 05。`07` 另依赖 03（参数化装配）。
- `08` 必须等全部实现落地后再改契约——契约不能声称尚未实现的行为。
- `09` 是收口步：全量验收 + selfcheck + 未做项移交。

## 约定

- **依赖方向**：新增 `src/gateway/identity.rs`、`middleware/tenant_key.rs`、`handler/business/app_key.rs` 均在**应用层 `gateway/` 内部**，依赖 shared 层（`shared::db` / `shared::models` / `shared::schema` / `shared::auth`）——合法方向。**不新增 crate、不新增顶层模块**（ADR-057 决策 5 明确：装配逻辑仍写在 `gateway` 模块内）。
- **为什么不把开户逻辑下沉 `shared/`**：`shared/db/` 是泛型 CRUD，红线明确「db 不得依赖具体 models」（`ARCHITECTURE.md` §3.2-4）；`shared/models/` 只描述结构不含查询逻辑（§3.2-3）。开户逻辑绑定具体 entity 且只有 open 通道消费，故留在 `gateway/`。**这是刻意的复用决策，详见步骤 02 设计要点 1。**
- **import**：跨模块一律绝对路径（`use crate::gateway::identity::resolve_or_create;`），禁止 `super::super::`。
- **错误处理**：handler / 中间件不得 `unwrap()` / `expect()`；中间件返回 `Result<Response, StatusCode>`（对齐 `jwt_auth`），handler 返回 `Result<Res, ApiError>`。
- **命名**：`app_id` 是本计划出现频次最高的标识，统一含义 = 「租户下的一把 key 所代表的外部应用」，**由 FacAI 生成**（ADR-057 决策 16）。
- **注释**：中文；本轮新增的每个决策点必须写「为什么这样定」，尤其是与 ADR 有偏差之处。
- **测试归口**：单元 `src/test/unit/`，真库集成 `src/test/integration/`，均在对应 `mod.rs` 登记。
- **行为契约**：改动落在 `gateway/handler/`、`gateway/middleware/`、`shared/schema/`、`shared/models/`，按 `coding-rule.md` §12.1 全部为**必须检查**场景，同步动作见步骤 08。
- **不自动提交**：本计划的实施收尾停在「selfcheck 全绿 + 交付汇报」，`git commit` / `push` 属对外动作，另经确认。

## 与 ADR 的偏差（已确认，须在契约中登记）

| # | ADR 原文 | 本计划实现 | 理由 |
|---|---|---|---|
| 1 | ADR-057 决策 7：open 进程「不得持有 `jwt_secret` / `mcp_secret_key` / RSA 私钥 / `skills_dir`」 | `jwt_secret` **类型层可选化**（`Option<String>`，取不到即 fail-closed 全拒）；`mcp_secret_key` / `llm.public-key-pem` **本就是 `Option`**；`skills_dir` / `skill_import_staging` **保持 `String`**，open 侧填占位值，靠「不挂载技能路由」保证不被消费 | 管理员决策（2026-09-28）：只有 `jwt_secret` 存在「误挂中间件即被真实读取」的运行期风险，故只有它值得类型化；路径类字段是功能面而非密钥面，类型化收益不抵其波及面。**结论记入 `spec/auth-contract.md`** |
| 2 | ADR-057 负面后果 7：签发动作「写审计」 | **仅 `tracing::info!` 结构化字段**（操作者 + 目标租户 + `key_id` / `app_id` / 动作），**不落 DB** | 管理员决策（2026-09-28）：ADR 未指定载体，且 `sys_tenant_keys` 自身的 `status` + 时间戳已构成 key 生命周期留痕；DB 落档待另立决策。**结论记入 `spec/auth-contract.md`** |
| 3 | ADR-057 决策 13：key 管理 Namespace「登记进 `ADMIN_PATHS`」 | 路径前缀取 **`/app-key`** 而非 `/tenant-key` | `SUPER_ADMIN_PATHS` 含 `/tenant` 且用 `starts_with` 前缀匹配——`/tenant-key` 会被超管名单先吃掉，导致租户管理员无法签发。**详见步骤 06 设计要点 1** |
| 4 | ADR-058 负面后果 2 的缓解项「开户写入审计」 | **仅 `tracing::info!` 结构化字段**（`tenant_id` / `app_id` / `external_user_id` / 影子 `user_id`），**不落 DB**，且**只记真正新建身份的分支**（幂等复用与并发落败不记） | 管理员决策（2026-09-29，review 阶段裁定）：与偏差 #2 的签发审计同形态；`ext_user_identities.created_at` + 影子行 `created_at` 构成 DB 侧留痕，独立审计表待另立决策。**结论记入 `spec/auth-contract.md`** |
| 5 | ADR-058 决策 3「外部身份恒 `kind = external` + `role = user`」 | 除开户处硬编码 `role = user` 外，**管理面写路径（`PUT` / `DELETE /user/{id}`）恒定过滤 `kind = platform`**，外部影子行一律 404 | 管理员决策（2026-09-29，review 阶段裁定）：ADR-058 负面后果 1 明确把「影子账号获得管理角色」列为可命中 `/media` 管理员豁免的越权路径；且影子行若被软删，`ext_user_identities` 的映射行仍在 → 该外部身份**永久 500 且无法重新开户**。这是决策 3 的必要强制，**不属** ADR-059 决策 4 所指的「借机收紧管理面」 |

## 实现偏差（与本文档伪代码不一致，已确认）

| # | 计划伪代码 | 实现 | 理由 |
|---|---|---|---|
| 1 | 步骤 05：`new_app_id() -> String`、`generate() -> GeneratedKey` | `anyhow::Result<String>` / `anyhow::Result<GeneratedKey>` | 二者都要读熵源（`/dev/urandom`），失败**必须可传播**（`?`），不能在库代码里 `unwrap` / `panic`（`coding-rule.md` 错误处理；调用方是 `/app-key` handler，panic 会击穿成 500）。审阅（2026-09-29）确认该偏差成立；因其为**计划伪代码级**而非 ADR 级，未收入上表 |
| 2 | 步骤 03：`build_openapi_for(assembly: &RouterAssembly)`（按装配配置取子集） | 无参 `build_openapi_open()`：取全量 spec 后按 `OPEN_ENDPOINTS` **按 operation 粒度**过滤 paths + 改写鉴权元数据 | 子集口径的事实源是 **`OPEN_ENDPOINTS`（步骤 07）而非 `RouterAssembly`**——同一份装配配置要同时喂路由与文档，口径一旦分叉（`assembly.chat` 为真但 `OPEN_ENDPOINTS` 漏 chat）就会产出「文档有、路由无」的 spec。让文档侧直读路由侧那份常量，分叉在结构上不可能。早期遗留的无调用点死代码 `build_openapi_for` 已于审阅阶段删除（2026-09-29） |
| 3 | 步骤 07 验收：`PUT` / `DELETE /conversation/{id}` → **404** | 实为 **405** | `/conversation/{id}` **路径本身存在**（`GET` 详情已开放），只是 `PUT`/`DELETE` 未注册 → axum 的 method-not-allowed 回退给出 405（带 `Allow` 头）。订正（2026-10-08，实测）已同步 `spec/api-contract.md` §11 与交付文档 `docs/external/open-channel-integration-guide.md`（该文档面向外部集成方，口径错了会直接误导） |
| 4 | 步骤 09 不变量 7：`grep NODE_OFFSET src/cli/mod.rs` 静态核验 | 追加单测 `src/test/unit/snowflake_node.rs`，偏移量计算抽为纯函数 `cli::offset_node_id(base, command)` | grep 只能证明「常量声明了三个不同值」，证明不了「分支挂对了偏移」与「折算后 node 位两两不等」——把 `Worker` 分支误写 `OPEN_NODE_OFFSET` 时 grep 全绿（三个值都在），但 worker 与 open 共用 `+16` 恒碰撞。node 位退化**无编译错误、无既有测试变红**，只有断言能拦。抽纯函数的前提是 `init_snowflake` 为 `OnceLock::set`（进程内只能初始化一次，单测无法直接调 `init_snowflake_per_role`） |

## 关键设计决策（各步骤展开）

1. **业务层零改动是目标，不是口号**：ADR-058 选影子账号方案的全部价值在于「归属、隔离、scope、`/media`、`/upload` 全部只认 `user_id + tenant_id`」。因此本计划**不允许**在任何归属校验点新增分支——凡出现「外部用户走另一套判定」的实现，即方案被做坏。
2. **两阶段严格分序**：058 先于 057（ADR-058「实现顺序」）——通道中间件在注入 `AuthUser` 前必须 upsert 身份映射。阶段 1 可独立上线（内部通道零影响），这是降风险的刻意切分。
3. **隔离靠「不挂载」而非「过滤」**：open 进程的 Router 物理上不含管理面 handler（ADR-057 决策 6）。参数化装配（步骤 03）不是为了复用代码省事，而是为了让「不需要的路由在该进程里不存在」成为可静态检查的事实。
4. **`app_id` 由 FacAI 生成、随 key 一次性下发**：外部自报会引入重复与冲突（ADR-057 决策 16）。它同时是 key 的命名空间、外部身份隔离维度、审计字段。
5. **secret 一次性显示、只存哈希**：与 ADR-033 的 api-key 不同（那个必须回读给 LLM provider），租户 key 只需比对，回读能力纯属额外风险（ADR-057 决策 14/15）。
6. **热路径不写库**：`sys_tenant_keys` **不设 `last_used_at`**——key 校验发生在每请求路径上，一次 UPDATE 即写放大。可观测性由访问日志承担。
