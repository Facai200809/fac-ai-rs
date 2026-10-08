# 步骤 09：全量验收与收口

> 文件：（只读验收 + `todos/README.md` 勾选 + `.workbuddy/memory/` 记要）
> 依赖：步骤 01–08

---

## 目标

按阶段分别验收、给出可复制的验证命令、固化安全核对清单，并把本计划**未覆盖**的事项明确移交，不留在模糊状态。

---

## 一、阶段门禁（两阶段可分别合入）

### 阶段 1 验收门（ADR-058 落地，open 通道尚不存在）

| 项 | 命令 / 动作 | 通过标准 |
|---|---|---|
| 迁移 | `cargo run -- migration` | 幂等成功；`sys_users.kind` 与 `ext_user_identities` 存在 |
| 编译测试 | `cargo check && cargo test --lib` | 全绿（既有失败项除外，须逐条说明理由） |
| 内部通道零回归 | 既有集成测试 `cargo test --lib -- integration:: --ignored` | 全绿 |
| 登录拒绝 | 用影子用户名 + 任意密码调 `POST /auth/login` | **401 且文案为「用户名或密码错误」**（非 500） |
| 管理端隐藏 | `GET /user/list` | 无 `kind = external` 行 |
| 内部通道不受影响 | `fac gateway` + 既有前端流程 | 行为与改造前一致 |

> **阶段 1 的价值**：它可独立合入主干并上线。ADR-058 的改造收敛在「两张表 + 一个 handler 判定」，内部渠道完全不受影响——这是本计划选择两阶段切分的目的。
>
> **「可独立上线」的边界（2026-09-29 review 阶段补注）**：此处指**代码可独立合入并运行**。ADR-058 的**行为契约文本**（`/auth/login` 拒绝外部身份、`/user/list` 与 `/user/{id}` 写路径恒定 `kind = platform`、`User` DTO 新增 `kind`、开户审计载体）统一在**步骤 08** 写入 `spec/`——步骤 08 的清单已含全部这些条目。因此阶段一单独上线时，`spec/` 尚未描述这部分行为，属**已知且已登记的偏差**；若要求「阶段一上线即契约完整」，须把步骤 08 的 §1/§2 两行提前到阶段一收尾执行。

### 阶段 2 验收门（ADR-057 落地，对外开放面成立）

**前置条件：ADR-059（批一）已合入主干。** 否则 `GET /open/v1/conversation/{id}` 会越权读任意会话（ADR-057 决策 10）。

| 项 | 命令 / 动作 | 通过标准 |
|---|---|---|
| 迁移 | `cargo run -- migration` | 幂等成功；`sys_tenant_keys` 存在 |
| 配置裁剪 | `FACAI_CONFIG=src/shared/config/config.toml cargo run -- open-gateway` | **启动失败**，文案指向 ADR-057 决策 7 |
| 配置裁剪 | `FACAI_CONFIG=deploy/config.open.toml cargo run -- open-gateway` | 正常启动 |
| 开放子集清单 | `cargo test --lib open_router` | `route_paths()` **精确等于** `OPEN_ENDPOINTS` |
| 管理面不可达 | 用合法 key 依次请求开放面的 `/user/list`、`/llm/providers`、`/skill/list`、`/tenant/list`、`/mcp/list`、`/group/list`、`/app-key/list`、`/agent/list`、`/access-log/list`、`/agent-log/list` | **全部 404**（路由不存在） |
| 认证 | 开放面任一业务端点无 key / 伪 key / 已禁用 key / 已过期 key / secret 错 | **全部 401，响应体为空且不可区分** |
| 身份串联 | 合法 key + `X-External-User-Id` 调 `POST /open/v1/conversation/create` | 200；`sys_users` 新增一行 `kind = external`；`ext_user_identities` 新增一行 |
| 幂等开户 | 同一标识连续两次 create | `user_id` 相同；`sys_users` / `ext_user_identities` 各只一行 |
| **隔离（核心不变量）** | A 标识建会话；B 标识（同 key、同租户）调 `GET /open/v1/conversation/{A 的 id}` | **404**（ADR-059 scope 生效） |
| **隔离（核心不变量）** | 同上，调 `GET /open/v1/conversation/list` | **不返回 A 的会话** |
| **隔离（核心不变量）** | 同上，调 `GET /open/v1/media/{A 的 id}/{path}` | **404** |
| 通道不互通 | 内部 JWT 用户调 `GET /conversation/{open 建的会话 id}` | **404**（同上作用域） |
| 主链路 | 完整走一遍 create → `/chat/stream` 订阅 → `/chat` 发送 → 收事件 → `/upload` 传文件 → 再 `/chat` 引用 file 块 → `/media` 取产物 | 全链路通；产物体积与 `Conversation.artifacts` 一致 |
| agent 强校验 | `POST /open/v1/conversation/create` 不传 `agent_id` / 传他租户 agent / 传禁用 agent / 传无 model 的 agent | **全部 422**（ADR-057 决策 17） |
| 不可变端点 | `PUT` / `DELETE /open/v1/conversation/{id}` | **405**（决策 10：不纳入开放子集。**订正 2026-10-08**：原文写 404，实测为 405——`/conversation/{id}` 路径存在（`GET` 已开放），只是两方法未注册 → method-not-allowed） |
| 无 Swagger | `GET /open/v1/swagger-ui` / `/open/v1/api-docs/openapi.json` | 404 |
| 健康检查 | `GET /open/v1/health`（无 key） | 200 `{"status":"ok"}` |
| 签发权限 | TenantAdmin 不传 `tenant_id` / 传他人 `tenant_id`；SuperAdmin 传任意；普通用户调任一 `/app-key/*` | 200 / **403** / 200 / **403** |
| secret 一次性 | `POST /app-key/create` 响应 + `GET /app-key/list` 响应 + `fac gen-doc --profile open` 输出 | 仅创建响应含明文 secret；其余无 |
| 密钥面 | open 进程启动后检查其 AppState（或加临时 debug 输出）| `jwt_secret = None` / `mcp_secret_key = None` / `llm_pubkey_pem = None` |
| 审计 | 签发 key 后检索日志 | 有 `key_id` / `app_id` / 操作者 / 目标租户；**无 secret** |
| **双进程 ID 隔离** | open 与 gateway 各建一个会话，比对两行 `id` 的 node 位 | 不同（`+16` 与 `+0`） |
| 自检 | `bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh` | **FAIL = 0** |

---

## 二、可 grep 的不变量（验收脚本）

```bash
# 1. 开放清单是唯一事实源：除 router.rs 的 OPEN_ENDPOINTS 外，不得有第二份开放端点清单
grep -rn "OPEN_ENDPOINTS" src/ --include=*.rs

# 2. open 装配不调用全量 namespaces()
grep -n "namespaces()" src/gateway/router.rs      # 仅应出现在 build_router_with 的 full 分支与 gen-doc 路径

# 3. 管理面路径不得出现在开放子集清单中
grep -nE '"/user"|"/llm"|"/skill"|"/tenant"|"/mcp"|"/group"|"/app-key"|"/agent"' src/gateway/router.rs

# 4. secret 明文不得进入日志（应无输出）
grep -rnE 'tracing::(info|warn|error|debug)!.*(secret|\.secret)' src/ --include=*.rs | grep -v "secret_hash"

# 5. 归属校验点不得出现「外部用户走另一套判定」（应无输出）
grep -rn "kind" src/gateway/handler/business/conversation.rs src/gateway/handler/business/chat.rs \
             src/gateway/handler/business/media.rs  src/gateway/handler/business/upload.rs

# 6. 影子账号角色不得从库读取（应无输出；role 必须硬编码 User）
grep -rn "UserRole::from_db_str" src/gateway/identity.rs

# 7. snowflake 偏移不得重复（静态 grep + 单测双层）
grep -n "NODE_OFFSET" src/cli/mod.rs          # 三个取值应分别为 0（其余命令）/ 8（worker）/ 16（open）
cargo test --lib snowflake_node               # 断言三角色偏移两两不等 + 恒落 5 位 node 域
```

不变量 5 是**本计划最重要的架构断言**：一旦 `kind` 出现在归属校验相关 handler 里，说明「影子账号让业务层零改动」这个前提被破坏，方案已走样（ADR-058 备选方案 B 的失败模式）。

不变量 7 原为纯 grep 级核验，2026-10-08 补单测后升级为双层：**grep 只能证明「常量声明了三个不同的值」，证明不了「折算后的 node 位两两不等」**。反例：把 `Commands::Worker` 分支误写成 `OPEN_NODE_OFFSET`（常量本身各自没写错、grep 看到三个值都在且各不相同），但 worker 与 open 实际共用 `+16` → 恒碰撞。同理，漏掉 `.rem_euclid(32)`、或让 `_` 分支也带上偏移，grep 都看不出来。真正的判据是「对配置值全合法域 `0..=31` 逐一求值后三角色两两不等」（数学上等价于「三者的偏移量 mod 32 互不相同」，但这层等价关系必须由测试钉住，不能靠人记得）。这正是 `src/test/unit/snowflake_node.rs` 的覆盖范围——偏移量计算已抽为纯函数 `cli::offset_node_id`，因为 `init_snowflake` 是 `OnceLock::set`，进程内只能初始化一次，单测无法直接调 `init_snowflake_per_role`。

---

## 三、发布顺序（单机部署）

```bash
# 0. 备份 DB（迁移不可逆，按既有运维要求）
bash scripts/deploy.sh status

# 1. 停旧进程（gateway + worker）
bash scripts/deploy.sh stop

# 2. 执行迁移（阶段 1 与阶段 2 各含一个迁移，可一次执行）
cargo run -- migration

# 3. 启新（gateway + worker 不变；新增 open-gateway）
bash scripts/deploy.sh deploy
FACAI_CONFIG=deploy/config.open.toml nohup target/release/fac open-gateway > deploy/logs/open-gateway.log 2>&1 &

# 4. 验收（本节第一部分的阶段 2 检查表）
curl -s http://<open-host>:8443/open/v1/health
```

**顺序约束**：

1. **迁移先行**：新代码读新列/新表；旧代码不读它们，故迁移可在滚动期先执行（向后兼容）。
2. **open-gateway 最后启**：它依赖 `sys_tenant_keys` 有数据——而数据由管理侧在 `/app-key` 签发产生，所以**必须先启内网 gateway**，管理员签发第一把 key，再启 open 进程并验证。
3. **首次签发后立即验证**：`curl -H "X-Tenant-Key: <k>.<s>" -H "X-External-User-Id: smoke" http://<open-host>:8443/open/v1/conversation/list`。
4. **`[gateway] host` 必须绑内网或 `127.0.0.1`**（ADR-057 决策 8）：上线前核对内网进程配置，让「不对公网开放」成为配置层保证，而非仅靠防火墙。
5. **TLS 由反代终结**（决策 8）：open 进程本身不实现 TLS，前置 Nginx / 网关负责；验证 HTTPS 可达后再放开外部流量。

---

## 四、未做项与移交（明确登记，不留模糊）

### 移交到 `todos/README.md`

- [x] 勾选「外部系统开放接口」章节的 5 个待办项，标注批二已出计划与实施结果（2026-09-29 完成）
- [x] 新增独立待办：**ADR 交叉引用回填**（见下）（2026-09-29 完成）

### 需回填 ADR（本计划实施后执行）

| ADR | 回填内容 |
|---|---|
| `decisions/057-tenant-key-open-channel.md` | ① 「关联决策」补 ADR-059 为**开放 `Detail` 的前置**（正文决策 10 已写，头部未列）；② **新增决策 18**：新建管理面资源不得复刻 `Detail` 缺口——即新资源必须显式声明作用域，这是 ADR-059 的延伸约束；③ 修订记录追加一行说明路径取 `/app-key` 而非 `/tenant-key` 的理由 |
| `decisions/059-resource-scope-alignment.md` | 「关联决策」补：与 ADR-058 并行、同为 ADR-057 的前置 |

> 这两处是 ADR 之间的引用关系补全，不改变任何已定决策内容；按 `coding-rule.md` §11 走修订记录，无需重新建档。

### 本计划明确不做（保留给后续决策）

| 项 | 依据 |
|---|---|
| 计量与配额（防自动开户被滥用） | ADR-058 负面后果 2 明确后置为独立决策 |
| `agent` 列举接口对外开放 | ADR-057 决策 17 明确本期不开放 |
| `sys_tenant_keys.last_used_at` | 步骤 05 设计要点 3：热路径写放大 |
| key 生命周期事件的 DB 落档 | README 偏差表 #2：本期为结构化日志 |
| `open-worker` 形态（分机部署） | ADR-057 决策 7 隐含前提 + `DEPLOYMENT.md` §4 |
| 凭据降权（受限 DB 角色） | ADR-057 负面后果 1：触发变更条件已写明 |
| 请求签名（timestamp / nonce） | ADR-057 负面后果 2：已预留位置 |
| `/media` 管理员豁免与 ADR-059 的统一 | ADR-059 负面后果 2 明确接受现状 |
| 应用级 IP 白名单 | ADR-057 负面后果 2 提及为缓解项，未定实现形态 |

### 外部确认项（2026-09-29 全部裁定，无遗留）

- [x] **外部平台的 `external_user_id` 字符集**：**已裁定**（2026-09-29）——影子用户名分段符由 `.` 改为 `__`（ADR-058 决策 8 修订），`normalize_external_user_id` 相应改为**禁 `__`**、限长 200，`.` 转为放行。含 `.` 的外部标识现可正常接入，无须再与接入方核对。
- [x] **外部平台后端不直连前端**的架构承诺（ADR-057 负面后果 2）：**已声明**——不作外部书面确认要求；声明落在计划 README「架构前提（声明）」与外部接入指引（§〇 前提 1、§七「必须由你方后端调用」）。
- [x] **`deploy.sh` 是否纳入 open 进程托管**：**已裁定（本阶段不纳入）**——open 进程需要独立配置文件（`config.open.toml`）与独立的 `validate_for(OpenGateway)` 密钥面校验，而 `deploy.sh` 当前按「一份 config 供 gateway / worker 共用」建模；纳入托管须同时改造配置分发与部署流程，属独立改动。现阶段的托管方式（自行 `nohup`）见 `DEPLOYMENT.md` §2.1。

---

## 五、交付汇报要求（本计划收尾）

实施完成后按 `facai-coding` 技能第八步汇报，内容包含：

1. 改动文件清单（新增 / 改造分组）
2. 测试结论（`cargo test --lib` 全量 + 两个集成套件；既有失败项须逐条说明与本次改动的无关性）
3. 自检结论（selfcheck 的 PASS / WARN / FAIL 计数）
4. **与计划的偏差**（若有，逐条给理由）
5. **未执行的动作**：git 提交 / 推送（属对外动作，另经确认）
6. 遗留待确认项（本节第四部分的三条外部确认已于 2026-09-29 全部裁定，无遗留）

---

## 六、验收总表

| 阶段 | 步骤 | 状态 |
|---|---|---|
| 一 | 01 identity-schema | ☑ 已实现（`cargo check` + `cargo test --lib` 全绿、selfcheck PASS 22/WARN 0/FAIL 0） |
| 一 | 02 shadow-account | ☑ 已实现（同上；另按 2026-09-29 review 裁定补：开户审计日志、管理面写路径 `kind` 守卫，见 README 偏差表 #4/#5） |
| 二 | 03 router-parameterization | ☑ 已实现（`src/test/unit/router_assembly.rs` + `src/test/unit/open_router.rs` 守门） |
| 二 | 04 config-role-profile | ☑ 已实现（`validate_for` 双向校验；反向校验实跑：内网 config 启 open 进程 → 拒绝启动） |
| 二 | 05 tenant-key-auth | ☑ 已实现（`middleware/tenant_key.rs` + `sys_tenant_keys`；失败一律 401 且响应体不可区分） |
| 二 | 06 key-management | ☑ 已实现（`/app-key` 已登记 `ADMIN_PATHS`，两层权限缺一不可） |
| 二 | 07 open-gateway | ☑ 已实现（`OPEN_ENDPOINTS` 8 条；`gen-doc --profile open` 产出与之逐条对应） |
| 收口 | 08 contract-sync | ☑ 已完成（2026-09-29；六份文档按逐份清单补齐，含新建外部接入指引） |
| 收口 | 09 acceptance-selfcheck | ☑ 已完成（2026-09-29；静态不变量 7 条 + 编译/单测/集成/自检 + open 进程正反向实跑，见 `todos/README.md`「批二交付后待办」；运行态外部调用项留待部署执行） |

> **收口后修订（2026-09-29 晚，管理员裁定，不改变上表步骤状态）**：
> ① 影子用户名分段符由 `.` 改为 `__`（**修订 ADR-058 决策 8**，含点外部标识自此可接入）；
> ② `csv` 纳入产物白名单（ADR-044 修订记录）；
> ③ 步骤 09 §4 三条外部确认项全部裁定（见上）；对应改动见各文件修订记录。
