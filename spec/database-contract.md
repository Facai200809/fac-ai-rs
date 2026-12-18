# 数据库行为契约

> 定义 MAS 系统与 PostgreSQL 交互的全部可观测行为保证。
> 所有 Entity 定义在 `shared/models/`，查询逻辑在 `shared/db/`。

---

## 1. 主键与 ID 生成

### 保证

- 主键 **MUST** 为 `BIGINT` 类型，列名 `id`，**不自增**。
- ID **MUST** 由雪花算法（`base::next_id()`）生成，在 ORM 层 `before_save` 钩子中自动填充。
- 调用方构造 `ActiveModel` 时 **MUST NOT** 手动设置 `id` 字段，**MUST** 使用 `..Default::default()` 省略。
- 雪花 ID 生成器 **MUST** 在进程启动时初始化（`base::init_snowflake(machine_id, node_id)`），未初始化时 `next_id()` 返回 `0`。
- 初始化 **MUST** 发生且仅发生在 `cli::run` 内（[`init_snowflake_per_role`](../src/cli/mod.rs)，ADR-050）：`base::init_snowflake` 底层为 `OnceLock::set`，二次调用静默失败，故入口（main.rs）不得先行初始化。
- **同一个 node_id 不得被两个并发写库的独立进程共用**（ADR-050）：Gateway 及其余命令用配置 `node_id`；Worker 使用 `(配置 node_id + WORKER_NODE_OFFSET).rem_euclid(32)`；OpenGateway 使用 `(配置 node_id + OPEN_NODE_OFFSET).rem_euclid(32)`（ADR-057 决策 11）。三者模 32 后**两两不等**，由 `src/test/unit/snowflake_node.rs` 守门（偏移量计算为纯函数 `cli::offset_node_id`）。`rs-snowflake` 位布局 `id = last_time_millis<<22 | machine<<17 | node<<12 | idx` 中，若两进程共用相同 machine/node_id 且各自 `idx` 撞同值，将产出相同 ID，落库触发 `chat_messages_pkey` 主键冲突。

### ID 格式

雪花 ID 由 `machine_id`（0-31）、`node_id`（0-31）和毫秒级时间戳组成，全局唯一且趋势递增。

---

## 2. 时间戳字段

### 固定四字段

每张表 **MUST** 包含以下四个时间戳字段，均存储 **UTC 毫秒级 Unix 时间戳**（`i64`）：

| 字段 | 类型 | 说明 |
|------|------|------|
| `id` | `BIGINT NOT NULL` | 雪花 ID，主键 |
| `created_at` | `BIGINT NOT NULL` | 创建时间，insert 时自动填充 |
| `updated_at` | `BIGINT NOT NULL` | 最后修改时间，每次 save 自动刷新 |
| `deleted_at` | `BIGINT NULL` | 软删标记，`NULL` = 未删除 |

### 自动管理保证

- `created_at` **MUST** 在首次 insert 时设置，后续 **MUST NOT** 被覆盖。
- `updated_at` **MUST** 在每次 insert 和 update 时刷新为当前时间。
- `deleted_at` **MUST** 在 insert 时初始化为 `NULL`。
- 这三个字段由 `ActiveModelBehavior::before_save` 钩子自动管理，调用方 **MUST NOT** 手动赋值。

---

## 3. 软删除

### 行为保证

- 系统的删除操作 **默认 MUST** 为软删除（设置 `deleted_at` 为当前时间戳）。
- 声明式 `Delete` View 默认软删，**MAY** 通过 `.hard_delete(true)` 切换为硬删除。
- 查询操作 **MUST** 自动过滤 `deleted_at IS NULL`，已删除记录对业务不可见。

### 查询过滤

| 查询方式 | 软删过滤 |
|----------|----------|
| `reader::one`（Select 查询单条） | 调用方自行 `.filter(deleted_at.is_null())` |
| `reader::all`（Select 查询全量） | 调用方自行 `.filter(deleted_at.is_null())` |
| `reader::list`（ListQuery 分页） | 调用方在 filters 中包含 `FilterItem::is_null("deleted_at")` |
| `View::Detail` / `View::Update` / `View::Delete` | 框架自动添加 `deleted_at IS NULL` |
| `View::List` / `View::All` | 框架自动添加 `deleted_at IS NULL` |

---

## 4. 多租户隔离

### 表分类

| 类型 | 宏 | tenant_id 字段 | 示例 |
|------|-----|----------------|------|
| 根实体 | `entity_base!` | 无 | `sys_tenants` |
| 多租户表 | `entity_base_with_tenant!` | `BIGINT NOT NULL` | `sys_users`, `chat_messages` 等 |

### 隔离保证

- 多租户表的每条记录 **MUST** 携带 `tenant_id`，标识所属租户。
- `tenant_id` 在 Create 时由 `active_from_body_tenant!` 宏从 `AuthUser.tenant_id` 自动填充，**MUST NOT** 来自客户端请求体。
- `View::List` / `View::All` **MUST** 追加**该资源声明的作用域**过滤（ADR-059 起作用域为**单点
  声明**的 `AuthScopes`，由该资源的 `List` / `All` / `Detail` / `Update` / `Delete` **共用**，
  不再是「一律隐式追加 `tenant_id = auth.tenant_id`」）；未声明作用域的资源按其显式声明
  （`AuthScopes::none()`）不追加归属过滤。
- `View::Detail` / `View::Update` / `View::Delete` **MUST** 同样追加该资源声明的归属作用域过滤
  （**ADR-059 批一已实现**，与 `List` 同源声明）——按 `{id}` 未命中（不存在**或不可见**）
  一律 `404`，**MUST NOT** 用 `403` 区分「不存在」与「无权」（不泄露资源存在性），
  且 **MUST NOT** 因角色豁免。逐条语义见 [auth-contract.md](./auth-contract.md) §5
  与 [api-contract.md](./api-contract.md) §4。

---

## 5. 表清单

### system 模块

| 表名 | 类型 | 业务字段 | 唯一约束 |
|------|------|----------|----------|
| `sys_tenants` | 根实体 | `name`, `status` | - |
| `sys_users` | 多租户 | `username`, `password_hash`, `role`, `kind`（`platform` \| `external`，默认 `platform`；ADR-058 决策 2）, `email`, `phone`, `display_name`, `group_id`, `status` | `username` |
| `sys_groups` | 多租户 | `name`, `description` | - |
| `sys_access_logs` | 多租户 | `user_id`, `method`, `path`, `status_code`, `ip`, `duration_ms` | - |
| `sys_agent_logs` | 多租户 | `conversation_id`, `level`, `module`, `message` | - |
| `ext_user_identities` | 多租户 | `app_id`, `external_user_id`, `user_id`（指向影子 `sys_users.id`，无外键）, `display_name`（开户快照） —— 外部标识 → 内部影子身份映射，使归属 / 隔离 / 产物 / 审计复用既有 `user_id + tenant_id` 机制（ADR-058 决策 4） | `(tenant_id, app_id, external_user_id)` 部分唯一（`WHERE deleted_at IS NULL`） |
| `sys_tenant_keys` | 多租户 | `key_id`（公开标识，明文可索引，随 secret 一次性下发）, `secret_hash`（secret 的 SHA-256 hex，定长 64；明文不落库、不落日志）, `app_id`（FacAI 生成的外部应用标识；同租户下可多把 key 复用同一 `app_id`，故本列不唯一）, `status`（`active` \| `disabled`，默认 `active`）, `expires_at`（毫秒时间戳，`NULL` = 不过期）, `name`（备注名，可空） —— 租户 key：一把 key 标识 `(tenant_id, app_id)`，外部系统开放通道的鉴权凭据（ADR-057 决策 2 / 14）；只存 secret 哈希、不可回读，且**不设 `last_used_at`**（key 校验在每请求热路径，逐请求 UPDATE 是写放大） | `key_id` 部分唯一（`WHERE deleted_at IS NULL`） |

#### `sys_users.kind` 值域（ADR-058 决策 2）

身份来源标记，**与 `role` 正交**（`kind` 回答「身份从哪来」，`role` 回答「能做什么」）：

| 值 | 含义 | 写入方 |
|----|------|--------|
| `platform` | 平台用户：FacAI 自有账号（管理面创建 / 注册） | 管理面 `POST /user/create`（**显式**置值，不依赖列默认值） |
| `external` | 外部身份：由外部平台声明，FacAI 建**影子行**承载 | 开放通道开户（`kind` + `role = user` 均硬编码） |

- 列定义：`VARCHAR(16) NOT NULL DEFAULT 'platform'`——存量行由默认值自动归类为平台用户，
  迁移**零回填、零停服**（ADR-058 决策 2）。
- **外部身份恒 `role = user`**：影子行的角色由开户代码硬编码，**MUST NOT** 从库读取
  （角色可来自库等于给自动建号开提权路径）。
- **不为 `kind` 建索引**：管理端 `kind = platform` 过滤是全表扫描的列表查询，且 `kind`
  选择度极低（平台用户占绝大多数），建索引收益为负。
- 值域解析 **MUST** 未知值回退 `platform`（默认更严：外部身份是少数派，兜底成平台用户
  不会意外放大权限）。

#### `sys_tenant_keys` 值域（ADR-057 决策 2 / 14）

| 列 | 值域 / 格式 | 说明 |
|----|------|------|
| `status` | `active` \| `disabled`（默认 `active`） | 解析 **MUST** 未知值回退 `disabled`——兜底更严（未知状态视为不可用，而非放行） |
| `key_id` | `fk_` + 16 位小写 hex | 公开标识，明文落库且可索引；**它不是秘密**，但「是否已签发」是 |
| `secret_hash` | 定长 `VARCHAR(64)` | `sha256(secret)` 的 hex。定长让「哈希算法被悄悄换掉」在 DDL 层可见（换算法必然改长度） |
| `app_id` | `app_` + 16 位小写 hex | 由 FacAI 生成（ADR-057 决策 16）；**同租户下多把 key 可复用同一 `app_id`**（轮换常态），故本列**不唯一** |
| `expires_at` | 毫秒时间戳，`NULL` = 不过期 | 对齐 §2「时间戳一律 UTC 毫秒级 i64」，故天然不转 string（ADR-015） |
| `name` | 可选备注名 | 轮换期区分新旧两把 key 的运维必需字段 |

- **不设 `last_used_at`**（ADR-057 README 关键决策 6）：key 校验在**每请求**热路径上，
  逐请求 UPDATE 属写放大，且会让本表变成高频写表。调用侧可观测性由访问日志承担。
- 状态与过期**在应用层判定，不下推 SQL**：`status = 'active'` 进 WHERE 会让「key 不存在」与
  「key 被禁用」在 SQL 层合并，管理端将无法展示禁用态的 key。
- key 的签发 / 启停**审计不落 DB**（结构化日志承载），DB 侧留痕由本表的 `status` +
  时间戳承担。详见 [auth-contract.md](./auth-contract.md) §5。

### chat 模块

| 表名 | 类型 | 业务字段 |
|------|------|----------|
| `chat_conversations` | 多租户 | `user_id`, `title`, `model_id`（bigint，可空；`NULL`/`0` = 未绑定 → 走 `llm_models.is_default` 兜底，ADR-033 决策 5/6；对应原字符串 `model`，存量值已丢弃不回填）, `system_prompt`, `status`, `max_turns`（默认 0 = 无限制）, `max_cost_cny`, `total_turns`, `total_cost_cny`, `artifacts`（JSONB，默认 `'[]'` 空数组，会话级产物索引——数组元素 `{path, suffix, size}`，对齐 artifact 事件字段；由 batch 末 workspace walker 以合并后全量覆盖落库，ADR-028 决策 5 修订 + ADR-034 + ADR-037）, `agent_id`（可空，绑定到 `agent_defs.id`；NULL = 未绑定 agent，保持现状行为，ADR-031） |
| `chat_messages` | 多租户 | `conversation_id`, `role`, `content` (JSONB), `token_count`, `batch`（批次号，1 起；NULL = 旧数据 / 未关联批次）, `turn`（batch 内相对轮次） |
| `chat_compaction_summaries` | 多租户 | `conversation_id`, `batch`（压缩点批次）, `turn`（压缩点轮次）, `summary`（摘要文本，LLM 压缩产物） —— 压缩摘要落库留档（ADR-052）；每 `(conversation_id, batch, turn)` 一条（唯一约束），多次压缩分别留档，重建取最后一条摘要并从压缩点之后的完整轮次拉取真实消息 |
| `ai_interaction_logs` | 多租户 | `conversation_id`, `user_id`, `batch` / `turn`（该次推理所在坐标，ADR-006）, `seq`（turn 内序号，还原元素顺序）, `role`（system / user / assistant / tool）, `entry_type`（system_prompt / request_messages / reasoning / text / tool_call / tool_result / error）, `content`（JSONB，**不截断**，形状由 entry_type 决定）, `model_name`（可空） —— AI 交互可观测日志（ADR-062）：一次推理的每个可观测元素一行，旁路写入失败仅 warn 不阻断推理；`request_messages` 存坐标引用 `[{role, batch, turn}]`，消息本体在 `chat_messages` 可查 |

#### `chat_conversations.status` 值域

会话生命周期状态，由 agent 运行时自动管理（详见 [agent-contract.md](./agent-contract.md) §1）：

| 值 | 含义 | 写入时机 |
|----|------|----------|
| `active` | 初始状态 | Conversation 创建时（默认值） |
| `running` | agent 正在执行 | LoopEngine 每轮 CAP 阶段更新 |
| `waiting` | 挂起等待外部决策 | 循环挂起（`ask_user` / Hook `Suspend` 决策） |
| `completed` | 正常完成 | 循环结束（EndTurn / 终止工具 / MaxTokens） |
| `budget_exhausted` | 预算耗尽 | 循环结束（轮次或成本超限） |
| `stopped` | 协作式停止（ADR-025） | run 在安全点收口（checkpoint `status="stopped"`，终态）；亦可由 `/chat/stop` 对「无未收口 job 且卡在 `running`」的残留会话兜底强置（ADR-025 决策 4，解除「永远 running」） |

> `error` 为预留状态（当前 agent 运行时不产生）。`running` 在正常路径下必伴随未收口 job（run 收口会改写为终态）；若出现「`running` 且无未收口 job」（worker 崩溃/异常残留）即卡死态，可由 `/chat/stop` 兜底强置 `stopped`。`stopped` 为终态：后续 `/chat` 准入恢复走既有状态机校验（无新增逻辑）；取消标志信号在 Redis（`agent:cancel:{conversation_id}`，带 TTL），不落 DB。

### agent 模块

| 表名 | 类型 | 业务字段 |
|------|------|----------|
| `agent_tool_executions` | 多租户 | `conversation_id`, `batch`（批次号，1 起；0 = 旧数据未划分，读取端归一为 batch 1）, `turn`（batch 内相对轮次）, `tool_name`, `tool_use_id`, `args` (JSONB), `result_summary`, `is_error`, `denied_by_hook`, `duration_ms` |
| `agent_run_snapshots` | 多租户 | `conversation_id`, `status`, `batch`（当前批次，1 起；0 = 旧快照，恢复时归一为 1）, `turn`（batch 内相对轮次）, `total_turns`（会话级累计轮次，恢复现场）, `cost_cny`, `state` (JSONB) —— 每 conversation 一份最新 run 快照（upsert） |
| `agent_resume_decisions` | 多租户 | `conversation_id`, `tool_use_id`, `action`, `mode`, `value` (JSONB) —— 挂起恢复决策 |
| `agent_skills` | 多租户 | `name`, `description`, `base_dir`（技能资源根目录绝对路径，SKILL.md 位于 base_dir/SKILL.md）, `source`（builtin / tenant / remote）, `trust_level`（high / medium / low）, `version`（默认 "0.0.0"）, `author`（默认 "unknown"）, `enabled`, `owner_user_id`（个人 owner，默认 0 = 平台虚拟用户 0（系统保留），ADR-031）, `visibility`（private / tenant / global，默认 'tenant'；global 仅 skill 可用，ADR-031）, `allowed_tools`（JSONB，可空；激活期间允许使用的工具白名单字符串数组，`NULL` = 未声明，按默认策略；前端 `POST /skill/create` `allowed_tools` 字段落库） —— 技能 catalog 元数据；唯一约束 `(tenant_id, name)`（部分唯一索引，仅 `deleted_at IS NULL` 行参与，软删除后可重建同名技能） |
| `agent_mcp_servers` | 多租户 | `name`, `description`, `endpoint`, `transport`（String，三态枚举 `auto \| streamable_http \| sse`，ADR-041；查库时未知值兜底 `auto` 运行时探测） `auth_type`, `auth_secret`（AES-256-GCM 加密，base64(nonce‖ciphertext)）, `enabled`, `status`（unknown / connected / failed）, `last_error`, `last_synced_at`, `tools`（JSONB，握手 tools/list 拉取的工具清单缓存 `McpToolInfo[]`；create / inspect 写入，未同步为 NULL）, `owner_user_id`（个人 owner，默认 0 = 平台，ADR-031）, `visibility`（仅 private / tenant，默认 'tenant'；mcp 不上市场无 global，ADR-031） —— MCP server 元数据（ADR-009）；唯一约束 `(tenant_id, name)`（部分唯一索引，仅 `deleted_at IS NULL` 行参与） |
| `agent_defs` | 多租户 | `owner_user_id`（个人 owner，默认 0 = 平台）, `name`, `description`, `system_prompt`（custom_system_prompt 指导主体段，注入完整 system_prompt 最末段）, `model_id`（bigint，可空；`0` = 未绑定 → 装配期报错，ADR-032 决策 3；对应原字符串 `model`，存量值已丢弃不回填，ADR-033 决策 5）, `max_turns`（预算：轮次上限，默认 0 = 无限制）, `max_cost_cny`（预算：成本上限元，默认 0 = 无限制）, `enabled` —— 用户自定义 agent 定义（ADR-031）；唯一约束 `(tenant_id, owner_user_id, name)`（部分唯一索引，仅 `deleted_at IS NULL` 行参与） |
| `agent_skill_bindings` | 多租户 | `agent_id`（FK → agent_defs.id）, `skill_id`（FK → agent_skills.id） —— agent ↔ skill 绑定（ADR-031，装配取绑定集）；唯一约束 `(agent_id, skill_id)`（部分唯一索引） |
| `agent_mcp_bindings` | 多租户 | `agent_id`（FK → agent_defs.id）, `mcp_server_id`（FK → agent_mcp_servers.id） —— agent ↔ mcp 绑定（ADR-031，mcp 仅本租户可绑定）；唯一约束 `(agent_id, mcp_server_id)`（部分唯一索引） |

> `agent_run_snapshots` 是事务性 checkpoint 的落盘点（见 [agent-contract.md](./agent-contract.md) §7）：消息与工具审计仍在 `chat_messages` / `agent_tool_executions`，`checkpoint()` 在单事务内同时写入三者并更新 `chat_conversations` 状态。
>
> `agent_skills` 属管理路径（CLI / 上传）读写，LoopEngine 运行时不写技能表（激活不产生 DB 写）；`tenant_id = 0` 表示平台级（内置/远程安装的公共技能），内置种子在装配与 `mas skill list` 时幂等登记（upsert）。
>
> `agent_mcp_servers` 属管理路径（CLI）+ 诊断写（装配回写 status / last_error / last_synced_at；create / inspect 回写 tools 工具清单缓存），LoopEngine 首 turn 读取启用 server 列表进行装配（ADR-009）。

| `agent_artifact_rules` | 多租户 | `match_tool_name`（匹配工具名）, `match_args`（JSONB，匹配 args 键值对）, `event_prefix`（自定义事件 type 前缀）, `stream_field`（流式输出字段名，可空）, `enabled` —— ArtifactSink DSL 规则（ADR-013）；agent 启动时按 tenant_id 加载一次，不热更新 |
| `agent_run_jobs` | 多租户 | `conversation_id`, `user_id`, `job_type`（run / resume）, `input_text`（run 模式用户输入）, `resume_payload`（JSONB，resume 模式恢复决策）, `run_id_hint`（客户端传入 runId 提示）, `extra`（JSONB，forwardedProps / tools / context 等透传字段）, `status`（pending / claimed / completed / failed）, `error_message`, `claimed_at`, `completed_at` —— Gateway chat 端点 PG 队列，独立 Worker 消费执行 LoopEngine。status 流转：pending → claimed（worker 领取）→ completed / failed。stale 恢复：claimed 超过 30 分钟（worker 崩溃）→ failed |
| `skill_import_jobs` | 多租户 | `user_id`（发起用户）, `status`（pending / claimed / completed / failed）, `filename`（原始 zip 文件名）, `staging_zip_path`（落盘 zip 绝对路径，worker 消费）, `description`（可选，前端 description 覆盖，worker 落库 agent_skills 时优先采用）, `skill_name`（成功结果）, `file_count`（成功结果：解压写入文件数）, `error_message`, `claimed_at`, `completed_at` —— skill 导入异步队列（ADR 决策）：Gateway `POST /skill/upload` 校验 zip 后缀 → 落盘 staging → 插入 pending 行 → 立即返回 `{job_id, accepted}`，独立 Worker 消费解压 / 校验 / 写入 `{skills_dir}/{tenant_id}/{name}/` 并落库 `agent_skills`，标记 completed（带结果）或 failed（带 error_message）；前端轮询 GET /skill/import/{id}。status 流转同 agent_run_jobs（claimed 过期 stale → failed，独立于 agent_run_jobs 的 reset_stale_state） |

### kb 模块（ADR-064）

| 表名 | 类型 | 业务字段 |
|------|------|----------|
| `kb` | 多租户 | `name`（≤255）, `description`, `embedding_model_id`（FK 语义 → `llm_models.id`；NULL = 回退 `[kb]` 内联 provider）, `embedding_dim`（向量维度，一期支持 1024 / 2048；绑定模型取模型标注维度，未绑定取 `[kb].embedding-dim`；决定 kb_chunks 向量写入/检索列）, `kg_enabled`（缺省 false：KG 建图与检索第三通道开关，ADR-067 决策 6） —— 知识库 |
| `kb_documents` | 多租户 | `kb_id`（FK 语义 → `kb.id`，无显式外键）, `title`（≤512）, `content`（markdown 原文；一期上传即入库，二期其他格式解析后仍以 markdown 中间格式落此列）, `status`（uploaded / parsing / chunking / embedding / ready / failed，见下值域）, `error`（失败原因，可截断）, `embedding_model`（实际使用模型名，ready 回填）, `embedding_dim`（实际维度）, `chunk_count`, `stale`（embedding 模型变更待重建） —— ingestion 状态机主体 |
| `kb_chunks` | 多租户 | `kb_id`（FK 语义 → `kb.id`；存储层隔离过滤列，恒出现在检索 WHERE）, `document_id`（FK 语义 → `kb_documents.id`）, `seq`（文档内序号，0 起）, `content`（chunk 原文）, `heading_path`（text[]，标题层级路径）, `char_start` / `char_end`（规范化文本中的字符区间，引用溯源）, `embedding`（pgvector `vector(1024)`，1024 维向量列）, `embedding_2048`（pgvector `vector(2048)`，2048 维向量列，ADR-064 修订 2026-11-20，智谱 Embedding-3 等）；写入/检索按 `kb.embedding_dim` 经 `dim_column` 选列（pgvector HNSW 要求固定维度，每维度一列），换模型走全量重建而非改列；也是三期 KG 抽取补跑的数据入口 |, `content_tokens`（空格分隔 FTS tokens，ADR-065：应用侧分词 `tokenizer::tokenize_for_fts`——CJK 双字 bigram + 拉丁/数字词元，与查询侧同一函数；不依赖 zhparser/pg_jieba 扩展）, `content_tsv`（tsvector 生成列 `GENERATED ALWAYS AS (to_tsvector('simple', content_tokens)) STORED`，由 PG 自动维护） —— 切片产物 + 向量 + 关键词索引；也是三期 KG 抽取补跑的数据入口 |
| `agent_kb_bindings` | 多租户 | `agent_id`（FK 语义 → `agent_defs.id`）, `kb_id`（FK 语义 → `kb.id`）, `enabled`（false = 关联保留但不进检索白名单） —— agent ↔ 知识库关联；三层门禁的白名单事实源（ADR-064 决策 6） |
| `kb_entities` | 多租户 | `kb_id`, `name`（规范名，全称优先）, `name_norm`（归一键：trim + 小写 + 全角→半角；部分唯一索引 (kb_id, tenant_id, name_norm)）, `entity_type`, `description`, `aliases`（text[]）, `embedding`（名+类型向量 vector(1024)）, `embedding_2048`（vector(2048)）, `embedding_model`, `weight`（抽到次数，合并累加） —— KG 实体（ADR-067，LightRAG 式抽取 + 归一合并） |
| `kb_entity_relations` | 多租户 | `kb_id`, `src_entity_id` / `dst_entity_id`（FK 语义 → `kb_entities.id`；部分唯一 (kb_id, tenant_id, src, dst, relation_type)）, `relation_type`, `description`（中文短语）, `keywords`（text[]，global 主题关键词，high-level 检索载体）, `weight` —— KG 关系 |
| `kb_chunk_entities` | 多租户 | `kb_id`, `chunk_id`（FK 语义 → `kb_chunks.id`）, `entity_id`（FK 语义 → `kb_entities.id`；部分唯一 (chunk_id, entity_id)） —— chunk↔entity 映射（LightRAG source_id 语义；非空即视为该 chunk 已建图，重跑跳过抽取） |

**`kb_documents.status` 值域**：

| 值 | 含义 |
|----|------|
| `uploaded` | 已入队待处理（retry 后回到此态） |
| `parsing` / `chunking` / `embedding` | 流水线中间态（worker 崩溃遗留超 30 分钟由启动恢复重置回 `uploaded`） |
| `ready` | 就绪（可检索；`stale = true` 时待重建） |
| `failed` | 失败（`error` 记原因，可 retry） |

**索引**：`idx_kb_documents_kb(kb_id)`、`idx_kb_chunks_kb(kb_id)`、`idx_kb_chunks_doc(document_id)`、`idx_agent_kb_bindings_agent(agent_id, kb_id)`、`idx_kb_chunks_hnsw`（HNSW，`embedding vector_cosine_ops`，原生 SQL 创建）、`idx_kb_chunks_tsv`（GIN，`content_tsv`，ADR-065 关键词通道）、`uq_kb_entities_norm` / `uq_kb_entity_relations` / `uq_kb_chunk_entities`（部分唯一，ADR-067）、`idx_kb_entities_hnsw`（HNSW vector_cosine_ops）与 `idx_kb_entities_hnsw_2048`（halfvec 表达式）、`idx_kb_rel_src` / `idx_kb_rel_dst` / `idx_kb_chunk_entities_kb` / `idx_kb_chunk_entities_doc`。向量检索统一走原生 SQL：恒带 `kb_id = ANY(白名单)` + `tenant_id` 过滤、`deleted_at IS NULL`、仅 `status='ready' AND stale=false` 文档（存储层隔离，ADR-064 决策 6.3）。

### llm 模块

> LLM 资源数据库化（ADR-033）：**平台级全局配置**（非租户可配置——由超级管理员决定本平台支持哪些 LLM 源 / 模型；本平台不提供 BYOK），LLM 源经两表承载，api-key 非对称加密 + 读写分置（gateway 持 RSA 公钥加密落库，agent/worker 持私钥解密装配）。创建 / 更新 provider 由超级管理员在 gateway `/llm` 端点完成，密钥明文写入配置文件 `[llm] public-key-pem` / `private-key-pem`，不再走配置文件声明 LLM 资源。

| 表名 | 类型 | 业务字段 |
|------|------|----------|
| `llm_providers` | 平台级 | `name`（提供方名称，如 DeepSeek / OpenAI）, `base_url`（服务 base_url）, `provider`（provider 适配名：openai / deepseek / anthropic / gemini / ollama）, `api_key_ciphertext`（`text`，RSA 公钥加密后的 base64 密文，**绝不存明文**；gateway 侧加密写入，agent/worker 私钥解密读取） |
| `llm_models` | 平台级 | `model_name`（模型名，如 deepseek-chat）, `provider_id`（FK → `llm_providers.id`，创建 / 更新时校验 provider 存在，保证不悬挂，ADR-033 决策 7）, `is_default`（`boolean NOT NULL DEFAULT false`，全局默认兜底模型标记；同一时刻至多一条 `true`，由 `POST /llm/models/{id}/default` 单事务「先全量清 false 再置单条 true」保证唯一，ADR-033 决策 6）, `input_price` / `output_price`（`DOUBLE PRECISION NOT NULL DEFAULT 0.0`，输入/输出单价，语义单位元/M = 每百万 token 人民币单价；0.0 = 未定价，超管经模型 CRUD 配置，ADR-063） |
| `llm_usage_records` | 多租户 | `conversation_id`（FK 语义 → `chat_conversations.id`，无显式外键）, `user_id`（记账主体，沿 conversation 解析，ADR-016）, `batch` / `turn`（该次推理所在坐标）, `model_name`（provider 实际请求的模型名）, `input_tokens` / `output_tokens`（provider usage 元数据）, `input_price` / `output_price`（计费时点单价快照，元/M；`0.0` = 未定价，ADR-063 拍照语义）, `cost_cny`（本次成本，元，按快照单价 × token 计算，四舍五入到 4 位小数；出账口径，ADR-063） —— 每次推理（一个 turn 一次 LLM 调用）一行 usage 明细（ADR-061）；取消 / 失败路径无 usage 捕获，不产生行 |

> `llm_models.provider_id` 显式外键约束 `fk_llm_models_provider`（ADR-033 决策 7，偏离 §6「系统 MUST NOT 创建外键约束」的通用约定，仅此表建立强关联）。

### memory 模块

| 表名 | 类型 | 业务字段 |
|------|------|----------|
| `mem_cold` | 多租户 | `entity_id`, `entity_type`, `key`, `value`, `source_conversation_id`, `confidence` |
| `mem_warm` | 多租户 | `entity_id`, `entity_type`, `key`, `value`, `source_conversation_id`, `expires_at` |
| `mem_hot` | 多租户 | `entity_id`, `entity_type`, `key`, `value`, `conversation_id` |

---

## 6. 索引约定

### 关联索引

系统 **MUST NOT** 创建外键约束，但 **MUST** 为所有关联字段创建普通索引。

索引命名规则：`idx_{table}_{col1}_{col2}`（多列用下划线拼接）。

### 索引清单（常规 38 条 + 部分唯一 7 条）

> **计数口径**：本清单为迁移中以 `CREATE INDEX` 创建的**常规索引**（含全表唯一索引，如
> `uq_compaction_summaries_conv_turn`），共 **38 条**；**部分唯一索引**（带 `WHERE` 条件、
> 以原生 SQL 创建）**另计 7 条**，列于本表下方的说明段。全库索引合计 45 条。
>
> 新增条目的依据见 §4 与 §5 各表的「类型」列。

| 表 | 索引列 |
|----|--------|
| `sys_users` | `group_id` |
| `sys_users` | `tenant_id` |
| `sys_groups` | `tenant_id` |
| `sys_access_logs` | `user_id` |
| `sys_access_logs` | `tenant_id` |
| `sys_agent_logs` | `conversation_id` |
| `sys_agent_logs` | `tenant_id` |
| `ext_user_identities` | `user_id`（`idx_ext_user_identities_user_id`，ADR-058） |
| `ext_user_identities` | `tenant_id`（`idx_ext_user_identities_tenant_id`，ADR-058） |
| `sys_tenant_keys` | `tenant_id`（`idx_tenant_keys_tenant_id`，ADR-057；管理端列表维度） |
| `llm_usage_records` | `tenant_id`, `user_id`（复合，`idx_llm_usage_records_user`，ADR-061） |
| `llm_usage_records` | `conversation_id`（`idx_llm_usage_records_conversation`，ADR-061） |
| `chat_conversations` | `user_id` |
| `chat_conversations` | `tenant_id` |
| `chat_conversations` | `agent_id`（`idx_chat_conversations_agent`，ADR-031） |
| `chat_messages` | `conversation_id` |
| `chat_messages` | `tenant_id` |
| `chat_compaction_summaries` | `conversation_id` |
| `chat_compaction_summaries` | `conversation_id`, `batch`, `turn`（唯一，`uq_compaction_summaries_conv_turn`） |
| `ai_interaction_logs` | `conversation_id`, `batch`, `turn`（复合，`idx_ai_interaction_logs_trace`，ADR-062） |
| `ai_interaction_logs` | `tenant_id`, `user_id`（复合，`idx_ai_interaction_logs_user`，ADR-062） |
| `mem_cold` | `entity_id`, `entity_type`（复合） |
| `mem_cold` | `tenant_id` |
| `mem_warm` | `entity_id`, `entity_type`（复合） |
| `mem_warm` | `tenant_id` |
| `mem_hot` | `entity_id`, `entity_type`（复合） |
| `mem_hot` | `tenant_id` |
| `mem_hot` | `conversation_id` |
| `agent_tool_executions` | `conversation_id` |
| `agent_tool_executions` | `conversation_id`, `batch`, `turn`（复合，替换原 `(conversation_id, turn)`） |
| `agent_run_snapshots` | `conversation_id` |
| `agent_resume_decisions` | `conversation_id` |
| `agent_resume_decisions` | `conversation_id`, `tool_use_id`（复合） |
| `agent_skills` | `tenant_id`, `enabled`（复合，`idx_agent_skills_tenant_enabled`） |
| `agent_mcp_servers` | `tenant_id`, `enabled`（复合，`idx_agent_mcp_servers_tenant_enabled`） |
| `agent_run_jobs` | `status`, `created_at`（复合，`idx_run_jobs_pending`，worker 轮询 pending） |
| `agent_run_jobs` | `conversation_id`（`idx_run_jobs_conv`） |
| `agent_defs` | `tenant_id`, `owner_user_id`（复合，`idx_agent_defs_owner`，ADR-031） |
| `agent_skill_bindings` | `agent_id`（`idx_agent_skill_bindings_agent`，ADR-031） |
| `agent_mcp_bindings` | `agent_id`（`idx_agent_mcp_bindings_agent`，ADR-031） |

> `agent_skills` 另有部分唯一索引 `uk_agent_skills_tenant_name`（`(tenant_id, name) WHERE deleted_at IS NULL`，原生 SQL 创建）。
>
> `agent_mcp_servers` 另有部分唯一索引 `uk_agent_mcp_servers_tenant_name`（`(tenant_id, name) WHERE deleted_at IS NULL`，原生 SQL 创建）。
>
> `agent_defs` 另有部分唯一索引 `uk_agent_defs_name`（`(tenant_id, owner_user_id, name) WHERE deleted_at IS NULL`，原生 SQL 创建）。
>
> `agent_skill_bindings` 另有部分唯一索引 `uk_agent_skill_bindings`（`(agent_id, skill_id) WHERE deleted_at IS NULL`，原生 SQL 创建）。
>
> `agent_mcp_bindings` 另有部分唯一索引 `uk_agent_mcp_bindings`（`(agent_id, mcp_server_id) WHERE deleted_at IS NULL`，原生 SQL 创建）。
>
> `ext_user_identities` 另有部分唯一索引 `uk_ext_user_identities_app_external`（`(tenant_id, app_id, external_user_id) WHERE deleted_at IS NULL`，原生 SQL 创建，ADR-058 决策 4）——它是外部身份映射的**唯一键**，也是并发开户的最终仲裁点。
>
> `sys_tenant_keys` 另有部分唯一索引 `uk_tenant_keys_key_id`（`(key_id) WHERE deleted_at IS NULL`，原生 SQL 创建，ADR-057 决策 2）——`key_id` 是认证热路径的查找键，软删后同 `key_id` 可重建。
>
> **`sys_users` 的既有索引不受 `kind` 影响**：本期**不为 `kind` 建索引**（理由见 §5「`sys_users.kind` 值域」：管理端过滤是全表扫描的列表查询，选择度极低，建索引收益为负）。

> **`chat_conversations.artifacts` 无需新增索引**（ADR-028）：产物索引仅整列读取 + batch 末 walker 全量覆盖（`persist_artifact_batch` 单事务内 SELECT → 合并 → 整体 Set），无按 path 查询维度。

---

## 7. 查询层契约

### reader（查询）

| 函数 | 签名 | 用途 |
|------|------|------|
| `reader::one` | `(db, Select<E>) → Option<Model>` | 单条查询，调用方构建 Select |
| `reader::all` | `(db, Select<E>) → Vec<Model>` | 全量查询，调用方构建 Select |
| `reader::list` | `(db, ListQuery) → PaginatedResult<Vec<Model>>` | 分页查询，配置式过滤 + 排序 |

### operator（增删改）

| 函数 | 签名 | 用途 |
|------|------|------|
| `operator::insert` | `(db, ActiveModel) → Model` | 插入，触发 `before_save(insert=true)` |
| `operator::update` | `(db, ActiveModel) → Model` | 更新，触发 `before_save(insert=false)` |
| `operator::soft_delete` | `(db, ActiveModel) → Model` | 软删，设置 `deleted_at` |
| `operator::delete` | `(db, ActiveModel) → DeleteResult` | 硬删，物理删除行 |
| `operator::begin` | `(db) → DatabaseTransaction` | 开启事务（checkpoint 单事务提交用，见 `agent-contract.md` §7） |

### 过滤操作符

`FilterFunc` 支持的操作符及其语义：

| 操作符 | 语义 | 值类型 |
|--------|------|--------|
| `EQ` | 等于 | 非空 |
| `NE` | 不等于 | 非空 |
| `GT` / `GTE` / `LT` / `LTE` | 比较 | 非空 |
| `LIKE` | 模糊匹配（自动包裹 `%`） | String |
| `NULL` | 为空 | 无 |
| `NotNull` | 非空 | 无 |
| `IN` | 在集合中 | List |

非法字段名 **MUST** 返回错误（不静默忽略）。

### 连接管理（全局单例池）

- PostgreSQL 连接池 **MUST** 进程内按数据库 URL 全局缓存唯一实例（`connector::connect`），全部调用方共享——**MUST NOT** 每次调用新建独立池。
- 池参数：`max_connections` 取配置；`min_connections = 2`（保持常驻连接）；`acquire_timeout = 10s`（池忙时快速失败）；`idle_timeout = 120s`（须短于远程 NAT/防火墙断连时间）；`max_lifetime = 300s`（强制连接定期重建，僵尸连接兜底）；`test_before_acquire = true`（获取前 SELECT 1 健康检查）。
- 历史背景：旧实现每次调用新建池，多池并存 + 远程网络慢导致连接频繁失效重建，本地端口耗尽（`os error 49`）与超长等待（INSERT 阻塞 100s+）。后曾因缺少 `max_lifetime` 导致僵尸连接堆积，`acquire_timeout` 内无法淘汰重建，报 `Connection pool timed out`——遂补充 `max_lifetime` + `idle_timeout` 缩短 + 显式 `test_before_acquire`。

### Redis 连接管理（全局单例池）

- Redis 连接池 **MUST** 进程内按 URL 全局缓存唯一实例（`create_pool`），全部调用方共享。
- 池参数：`max_size = 10`；`wait / create / recycle` 超时均 **MUST** 为 5s（避免远程 Redis 慢时无限挂起）。
- `publisher::publish` 单次发布 **MUST** 有 5s 超时保护（`tokio::time::timeout`），超时返回 Err 由调用方 warn 不中断。

---

## 8. 分页保证

- `Pagination::new(page, per_page)` **MUST** 将 `page` 下限钳为 `1`，`per_page` 范围钳为 `1..=200`。
- `offset` 计算公式：`(page - 1) * per_page`。
- `total_pages` 计算公式：`total.div_ceil(per_page)`，`total = 0` 时 `total_pages = 0`。
