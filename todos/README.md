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
> **批次安排**：批一 = 059（已实施）；**批二 = 058 + 057（计划已出** `docs/plans/057-058-open-channel/`**，实现主体完成；2026-09-29 审阅结论「不通过（3 处阻断，全部落在步骤 08 契约同步）」，同日已按清单补齐并收口，并于当晚二轮裁定闭合全部 4 项遗留——见下方「批二交付后待办」全部勾选项**）。

### 批二待办：拆实现计划并实施（ADR-058 + ADR-057）

- [x] **拆计划**：已出一份计划 `docs/plans/057-058-open-channel/`（**合一份、按阶段切分**——管理员 2026-09-28 定；两 ADR 动的代码合流度高，先例 `24-llm-resource-db` 覆盖 ADR-031/032/033），覆盖 ADR-058 决策 1–11 + ADR-057 决策 1–17，共 9 步
- [x] **规模控制**：9 步（在 `facai-plan` 5–10 步上限内）；阶段 1 = 步骤 01–02（ADR-058，可独立上线），阶段 2 = 步骤 03–07（ADR-057），收口 = 步骤 08–09
- [x] **阶段 1（ADR-058 身份与 schema）**：步骤 01 新表 `ext_user_identities` + `sys_users.kind`（`platform` | `external`，`NOT NULL DEFAULT 'platform'`）+ migration；步骤 02 影子账号与幂等开户、登录显式拒绝 `kind=external`、管理端用户列表过滤 `kind=platform`
- [x] **阶段 2（ADR-057 通道与进程）**：步骤 03 `build_router` 参数化（子集挂载 + 独立路由清单 + 中间件开关）与 multipart 路由拆分；步骤 04 裁剪版配置与 `validate_for(role)` 按角色校验（含反向检查「open 进程不得持有 jwt-secret」）；步骤 05 `/open/v1` 前缀 + `tenant_key_auth` 中间件 + `sys_tenant_keys` 表；步骤 06 租户 key 管理 Namespace `/app-key`（**须登记 `ADMIN_PATHS`**，否则任意登录用户可自签 key）；步骤 07 `fac open-gateway` 子命令（同二进制、不拆 crate）+ 独立 snowflake node_id（+16）+ 开放子集 8 类端点（含 `/upload` `/media`）
- [x] **前置约束**：阶段 2 依赖阶段 1；对外开放依赖 ADR-059（批一）已上线；开放子集**复用** ADR-059 的归属校验，不得另写一套
- [x] **收口**：步骤 08 剩余项 + 步骤 09 全量验收——**已于 2026-09-29 全部补齐**（六份契约文档 + 两处自检脚本缺陷 + 四个集成套件回归，逐项见下方「批二交付后待办」）。ADR 交叉引用补记已完成：`057` 加「关联决策 → 059 前置」与 `/app-key` 路径理由（并入新增**决策 18**）、`059` 补「与 058 并行、同为 057 前置」

### 批二交付后待办（2026-09-29 记）

- [x] **代码审阅（已完成，2026-09-29）**：按 `facai-review` 独立审核批二（提交 `6be2a3f` / `e65bed6` / `8b16ecb`），不采信执行者报告、逐份重读原始材料。
  **结论：不通过（3 处阻断）——全部落在「步骤 08 行为契约同步未完成」，实现代码本身未发现语义缺陷。**
  已核通过（抽样）：`OPEN_ENDPOINTS` 8 条与计划步骤 07 逐条一致；`view.rs` 的 `route_path` / `route_method` 双观察面链路正确（`Namespace::endpoint()` 读 `EndpointRegister`、`only()` 读 `EndpointDoc`）；`middleware/auth.rs` 的 `ignore-contract` 已按要求移除且 `/app-key` 已登记；`list_users_handler` 的 `order_by: vec![]` 与 `View::List` 一致（非回归）。
  已确认「计划外改动」全部成立：`RouterAssembly.chat_health`（开放子集须排除 `/chat/health`，决策 4）；`key::new_app_id()` / `generate()` 返回 `anyhow::Result`（熵源失败须可传播，`key.rs:74-75`）；`view.rs` 补 6 个 View 的路由元数据（不补则开放子集静默丢路由 / 丢文档）；`POOL_CACHE` 键由「URL」改「URL + tokio runtime Id」（根因准确）；两处测试期望订正（405 + `Allow` 头、纯文本体断言）。
  **本次审阅已处理 4 处**：① 删 `middleware/jwt.rs` 的 `selfcheck:ignore-contract`（理由「运行时逻辑一字未动」与同文件新增的 fail-closed 早返回矛盾）；② 撤 `handler/view.rs` 的 `selfcheck:ignore-coverage`（「无可测纯逻辑」不成立——本批新增 24 处路由元数据纯逻辑），改以 `src/test/unit/view_route_meta.rs` 守门；③ 删 `router.rs` 的 `build_openapi_for`（无调用点死代码）；④ 补记 `new_app_id` / `generate` 返回值偏差至计划 README 偏差表。
- [x] **步骤 08「行为契约同步」已完成（2026-09-29 补）**：按 `08-contract-sync.md` 逐份清单六份全部补齐：
  - [x] `spec/auth-contract.md`：§1 签发 `jwt_secret: Option` + **fail-closed** 验证段；§3 `/open/v1/health`（机制说明：不走白名单、在鉴权层之外）；§4 双通道并列注入图；§5 四个新小节「租户 key 通道（ADR-057）」「外部身份与影子账号（ADR-058）」「管理面过滤与写路径守卫」「key 的签发与审计（ADR-057）」；§8 `/app-key` 入管理员行 + 路径名理由（前缀匹配坑）；§9 配置依赖表格化；新增 §10「进程角色与配置裁剪」、§11「开放面隔离」
  - [x] `spec/api-contract.md`：§5 `/user` 五行 `kind` 语义 + `User` DTO `kind` + 写路径守卫；§5 `/conversation` 双通道段；§5 新增「租户 key 管理（`/app-key`）」「开放通道（`/open/v1`）」（8 端点映射表 + 与内部通道 7 行差异表）；§6 `AppKey` DTO 剥离保证（不含 `secret`）；§8 `gen-doc --profile open`；新增 §11「外部平台接入头契约」
  - [x] `spec/database-contract.md`：§4 四条隔离保证改写为 ADR-059 单点声明口径（第 81 行「`Detail`/`Update`/`Delete` 当前不强制」→ **已实现**）；§5 新增 `sys_users.kind` / `sys_tenant_keys` 值域两小节；§6 索引标题由「33 条」→「**常规 36 条 + 部分唯一 7 条**」并补 3 行
  - [x] `spec/migration-contract.md`：§4 末尾补两个增量迁移小节（`m20260928_000001` / `_000002`，含表、索引表与 down 反序）
  - [x] `DEPLOYMENT.md`：§1 形态总览加「单机三进程（内部面 + 对外开放面）」；§2.1 open 进程段（独立配置、`jwt-secret` 键**整体省略**、未纳入 `deploy.sh` 托管）；§2.2 三组件共享表；§3.2「收敛的是进程内存不是物理机」；§5 拆为「上线前核对（9 项）」+「将来转多实例/分机」
  - [x] `docs/external/open-channel-integration-guide.md`：**新建**（约 290 行，7 节：三前提 / 接入前准备 / 认证方式 / 完整调用序列 / 会话标识持久化 / 边界与限制 / 错误码，不含内部实现细节）
  > **口径更正**：原文「§6 索引应更新为 38 条」有误——实测 **常规 36 条 + 部分唯一 7 条 = 43 条**，原「33 条」是把部分唯一也算进常规口径；按 ADR-059 的索引清单逐条重数后落定。
- [x] **步骤 09 全量验收（2026-09-29 补）**：静态核验 + 可跑的门禁项全部签核：
  - 7 条可 grep 不变量**全部通过**：① `OPEN_ENDPOINTS` 唯一事实源（`router.rs:61` 单点定义，其余均为派生/测试）② `namespaces()` 仅 3 处（`full` 分支 / 定义 / gen-doc）③ 管理面路径（`/user` `/llm` `/skill` `/tenant` `/mcp` `/group` `/app-key` `/agent`）在 `router.rs` 零出现 ④ secret 不入日志 ⑤ `kind` 不出现在 `conversation.rs` / `chat.rs` / `media.rs` / `upload.rs`（**本计划最重要的架构断言**）⑥ `gateway/identity.rs` 无 `UserRole::from_db_str` ⑦ `NODE_OFFSET` `+8`/`+16` 不重复
  - `cargo check --all-targets` 零 error；`cargo run -- gen-doc --profile open` 产出 **8 条 `/open/v1/*`**、全部带 `x-auth`
  - **反向校验**：`FACAI_CONFIG=src/shared/config/config.toml fac open-gateway` → **拒绝启动**，两条文案分别指向决策 8（缺 `[open]`）与决策 7（持有 `jwt-secret`）
  - **正向校验**：open 进程真实启动后 `GET /open/v1/health` → **200 `{"status":"ok"}`**；`/open/v1/conversation/list` 无 key → **401**；`/open/v1/swagger-ui`、`/open/v1/api-docs/openapi.json`、`/user/list`、`/open/v1/user/list`、`/open/v1/app-key/list` → **404**（临时配置 `0o600` 生成、验完即删，进程已停，无残留）
  - `cargo test --lib` **1051 passed / 1 failed**（`mcp_probe::探测_连接被拒_返回网络不可达`——沙箱 `HTTP_PROXY` 把「连接被拒」转成 502 的**环境性**失败，与本计划无关）；`cargo test --lib -- integration:: --ignored` **71 passed / 0 failed**；`selfcheck.sh` **PASS 19 / WARN 0 / FAIL 0**（**2026-10-08 更新**：新增 `snowflake_node` 单测 5 条后为 `--lib` **1057 passed / 1 failed** / 110 ignored，失败项与原因不变）
  > 运行态清单中「真实外部平台调用 + A/B 标识隔离实跑 + 双进程 node 位比对」仍**留待部署时**执行——需真实 key 与外部调用方，静态核验无法覆盖；隔离不变量已由 `integration::open_channel_smoke` 在进程内覆盖（`开认证失败五种情形` / `开端到端_跨外部标识读会话返回404`）。
- [x] **回归补跑（2026-09-29 补）**：`chat_stop_smoke` 2 条已修（新增 `ensure_llm_fixture` 夹具，`model_id` 由硬编码改为按夹具行实际雪花 id），**并顺带发现同类缺陷 2 处 + 测试数据不匹配 1 处**（原文未记，但属步骤 09 门禁「`integration:: --ignored` 全绿」的必做项）：
  - `worker_smoke`（2 条红）：`model_id` 硬编码 `1001/1002/1003` 且从不铺行 → 同款 `ensure_llm_fixture(db, cfg, tag)` 夹具。**修的过程还暴露两个更深的测试基建缺陷**：① 该套件从不调 `base::init_snowflake`，使 `next_id()` 恒返回 0（`ID_GEN` 未初始化 → `unwrap_or(0)`）——原实现每张表只插一行故未暴露，夹具一多即撞主键；已在其 `test_db()` 内显式初始化，顺带消除「单独跑 / 全量跑行为不一致」的顺序依赖；② 该用例的清理只在跑完时执行，装配失败中断会残留 `材料分析员` 撞 `uk_agent_defs_name` → 新增 `purge_stale_bound_fixture` 幂等前置
  - `chat_stop_smoke::入口即停…`（同一套件的第 3 个断言）：断言在 **pub/sub 通道**上等事件，而 ADR-049 已把事件出口改成 **XADD Redis Stream**（复用同一 key）→ 订阅永远收不到，**该断言自 ADR-049 起就不可能通过**。改用 `turn_stream::xrange_all` 直读事件流
  - `upload_file_smoke::上传后chat消息file块wire契约`：上传 `data.csv`，而 `csv` 原先不在 `ALLOWED_ARTIFACT_EXTENSIONS` → 恒 422。**已裁定纳入白名单**（2026-09-29，见下条二轮裁定 ④），该用例已回改为 `.csv` 以真实覆盖新入口。
  > **已裁定（2026-09-29）**：`csv` 纳入 `ALLOWED_ARTIFACT_EXTENSIONS`（该白名单对 `write_file` / `/media` / `/upload` **共用**，ADR-044 派生展示侧；`csv` 非脚本类故展示侧自动放行）。改动：`shared/policy/artifact.rs` + 单测 + `spec/{agent,auth,api}-contract.md` + `decisions/044` 修订记录。
- [x] **`selfcheck.sh` 自身两个缺陷已修（2026-09-29 补）**：
  - ① 覆盖度「方式 2」永久失效：根因是 `set -uo pipefail` 下 `xargs grep -rl … | grep -q .` 中 `grep -q` 命中即退出、上游 `xargs/grep` 收 SIGPIPE(141) 使整条管道判定为失败 → 改为「测试文件内容合并为单份索引 + 每源文件一次 `grep -cF`」。顺带根治了全量跑时的进程风暴（`--all` 首次触发 Exit 137，即每源文件 × 每测试文件的 `xargs` 进程爆炸）
  - ② 散落测试代码规则连注释行一起匹配 → `TEST_HITS` 管道追加 `grep -v -E '^[^:]+:[0-9]+:[[:space:]]*//'`（只排除整行注释，行尾注释不排除，保留规则本意）
  > 复验：`selfcheck.sh`（默认口径）**PASS 19 / WARN 0 / FAIL 0**，`§测试覆盖度 → [PASS]`——此前两处 WARN（jwt 覆盖误报、router 契约提示）均已消除。
- [x] **二轮裁定闭合 4 项遗留（2026-09-29 晚，管理员逐项裁定）**：
  - **① 分隔符改 `__`（回 ADR 层，不是改实现）**：外部平台的 `external_user_id` 常含 `.`，而原影子用户名以 `.` 分段、故必须禁 `.` 进入标识 → 实测会挡掉含点标识。**修订 ADR-058 决策 8**：分段符改**双下划线 `__`**；实现随之改为「禁 `__`、放行 `.`」（`identity.rs` 新增 `SHADOW_USERNAME_SEP` 常量，`normalize_app_id` 同步禁 `__`）。同步 plan 02/05/08/09、`spec/auth-contract.md` §5、外部接入指引 §二。
  - **② 外部后端不直连前端**：不作外部书面确认，改以**声明**落地——计划 README 新增「架构前提（声明）」块，外部接入指引已含 §〇 前提 1 与 §七「必须由你方后端调用」。
  - **③ `deploy.sh` 纳入 open 进程托管**：裁定**本阶段不纳入**——open 需独立 `config.open.toml`，而该脚本现按「一份 config 供 gateway / worker 共用」建模，纳入须同时改造配置分发与部署流程，属独立改造。`DEPLOYMENT.md` §2.1 与步骤 09 §4 同步为「已裁定」。
  - **④ `csv` 纳入产物白名单**：`shared/policy/artifact.rs` 写入白名单加 `csv`（展示侧派生自动放行），单测 + `spec/{agent,auth,api}-contract.md` + `decisions/044` 修订记录同步；`upload_file_smoke` 用例回改 `.csv`。
- [x] **计划文档三处偏差回填（2026-10-08，管理员裁定「回填偏差」）**：批二编码完成度核查时发现「计划文档 ≠ 实现」三处，逐处订正 + 补测试：
  - **① 步骤 03：`build_openapi_for(&assembly)` 名漂移**：实际实现是**无参** `build_openapi_open()`——取全量 spec 后按 `OPEN_ENDPOINTS`（归一化 + `/open/v1` 前缀）**按 operation 粒度**过滤 paths，并把鉴权元数据改写为 `x-auth: tenant_key`。差异理由是口径事实源的选择：子集应由 **`OPEN_ENDPOINTS`（步骤 07）** 单点决定，而不是 `RouterAssembly`——同一份装配配置要同时喂路由与文档，一旦分叉就会产出「文档有、路由无」的 spec。已订正 plan 03 的函数签名 / 调用链 / 验收项共 3 处，并登记计划 README 实现偏差表 #2
  - **② 步骤 07：`PUT` / `DELETE /conversation/{id}` 实为 405，计划写 404**（实测）：`/conversation/{id}` **路径本身存在**（`GET` 详情已开放），只是两方法未注册 → axum 的 method-not-allowed 回退给出 **405**（带 `Allow` 头）。与「跨租户 / 路径整体不存在」的 404 语义不同（405 泄露「资源存在」这一点，恰好是对集成方的有用提示）。**共 4 处口径同步**：plan 07 验收表、plan 09 阶段 2 检查表、`spec/api-contract.md` §11、交付文档 `docs/external/open-channel-integration-guide.md`（边界表 + 错误码表新增 405 行）——后两者面向外部集成方，口径错了会直接误导调用方；另同步 plan 08 的错误码清单
  - **③ node 位 `+8 ≠ +16` 可测未测**：原仅有步骤 09 不变量 7 的 `grep NODE_OFFSET` 级核验。**grep 只能证明「常量声明了三个不同值」，证明不了「分支挂对了偏移」**——把 `Commands::Worker` 分支误写成 `OPEN_NODE_OFFSET`（常量各自没错、grep 全绿）时 worker 与 open 共用 `+16` 恒碰撞。处置：把偏移量计算抽为纯函数 `cli::offset_node_id(base, command)`（抽出的前提是 `init_snowflake` 为 `OnceLock::set`、进程内只能初始化一次，单测**无法**直接调 `init_snowflake_per_role`），新增 `src/test/unit/snowflake_node.rs` 5 条用例（取值 0/8/16、其余命令保持原值、`base` 全合法域 `0..=31` 两两不等、恒落 5 位域、模 32 边界语义）；不变量 7 升级为「grep + 单测」双层；`spec/database-contract.md` §1 补 OpenGateway 偏移（原文只写 Worker，属契约遗漏）
  > 三处偏差均登记计划 README「实现偏差」表（#2 / #3 / #4）；编码侧零行为变更（`offset_node_id` 与原 match 分支逐路径等价）。

---

## 已完成

- **外部系统开放接口**（ADR-057 + ADR-058 + ADR-059；2026-09-28 决策 → 2026-09-29 收口）
  - 批一 = **ADR-059 作用域对齐**：已实施（`docs/plans/59-resource-scope-alignment/`）
  - 批二 = **ADR-058 外部用户身份 + ADR-057 租户 key 开放通道**：已实施（`docs/plans/057-058-open-channel/`，9 步全收口，见上一节勾选项）
  - 交付物：开放网关 `fac open-gateway`（同二进制 + `gen-doc --profile open`）、`/open/v1` 8 类端点、`/app-key` 管理面、影子账号幂等开户、六份契约同步、`docs/external/open-channel-integration-guide.md`
  - **遗留（未随本批关闭）**：仅 `/open/v1` 实网调用与 A/B 标识隔离实跑（部署时按步骤 09 阶段 2 表执行）。2026-09-29 二轮裁定后其余四项均已闭合——`csv` 纳入产物白名单、`deploy.sh` 本阶段不纳入 open 托管、`external_user_id` 字符集随分隔符改 `__` 而定（`.` 转放行）、后端不直连前端改以**声明**落地（计划 README + 接入指引）
