# HTTP API 行为契约

> 定义 MAS Gateway 层暴露的 HTTP API 行为保证。
> 实现在 `src/gateway/`，基于 axum 0.8 + utoipa OpenAPI。

---

## 1. 请求处理流水线

```
HTTP Request
  → JWT 中间件（白名单放行 / 验签注入 AuthUser）
    → Endpoint 框架（Path 提取 → Query 反序列化 → Body 反序列化）
      → Handler 业务函数（State + Req → Result<Res, ApiError>）
        → 成功：(200, JSON(Res))
        → 失败：ApiError → HTTP 错误响应
```

### 反序列化保证

- Body 反序列化 **MUST** 按 `Content-Type` 选择解析器：
  - `application/x-www-form-urlencoded` → `serde_urlencoded`
  - 其他（含无 Content-Type）→ `serde_json`
- Body 反序列化失败 **MUST** 返回 `422 Unprocessable Entity`，响应体为错误描述文本。
- Query 反序列化失败 **MUST** 返回 `422`。

---

## 2. 错误码契约

### 统一错误类型

所有 API 错误 **MUST** 通过 `ApiError` 表达，映射到 HTTP 状态码：

| ApiError 变体 | HTTP 状态码 | 响应体 | 触发场景 |
|---------------|-------------|--------|----------|
| `Validation` | 422 | 错误描述文本 | Body / Query 反序列化失败 |
| `Unauthorized` | 401 | 错误描述文本 | 未认证 / token 失效 / 用户名密码错误 |
| `NotFound` | 404 | 错误描述文本 | 资源不存在 |
| `Internal` | 500 | `"Internal Server Error"` | DB / IO 等内部错误 |

### 安全保证

- `Internal` 错误 **MUST NOT** 在响应体中暴露内部错误详情（避免信息泄露）。
- 内部错误详情 **MUST** 通过 `tracing::error!` 记录到日志。
- 登录失败（用户不存在 / 密码错误）**MUST** 返回相同的错误文案（`"用户名或密码错误"`），避免用户名枚举。

---

## 3. 统一请求上下文 `Req<Body, Query>`

所有 handler 接收统一请求上下文，由框架在进入 handler 前完成提取和反序列化：

| 访问方法 | 返回类型 | 失败行为 |
|----------|----------|----------|
| `req.body()` | `&Body` | 不可能失败（已反序列化） |
| `req.query()` | `&Query` | 不可能失败 |
| `req.path::<T>()` | `Result<T, ApiError>` | 提取失败 → `Internal` |
| `req.auth()` | `Result<&AuthUser, ApiError>` | 未认证 → `Unauthorized` |
| `req.auth_opt()` | `Option<&AuthUser>` | 公开端点使用 |

### HTTP 方法与 Body/Query 组合

| 方法 | Body | Query | 说明 |
|------|------|-------|------|
| GET / DELETE | `NoBody` | 可选 | 无请求体端点 |
| POST / PUT | 必须实现 `DeserializeOwned` | 可选 | 带请求体端点 |

- GET / DELETE 端点 **MUST NOT** 声明带请求体的 Body 类型（编译时通过泛型约束阻止）。
- POST / PUT 端点 **MUST NOT** 使用 `NoBody`。

---

## 4. 声明式 CRUD View 端点

### 端点模板

每个资源组通过声明式 View 自动生成标准 CRUD 端点：

| View | HTTP | 默认路径 | 说明 |
|------|------|----------|------|
| `List` | GET | `/list` | 分页列表，支持白名单字段过滤 |
| `All` | GET | `/all` | 全量列表，不分页 |
| `Detail` | GET | `/{id}` | 单条详情 |
| `Create` | POST | `/create` | 创建资源 |
| `Update` | PUT | `/{id}` | 更新资源（部分更新） |
| `Delete` | DELETE | `/{id}` | 删除资源（默认软删） |

### 归属作用域（ADR-059）

同一资源的作用域 **MUST** 在资源装配处**单点声明**（`AuthScopes`），并由该资源的
`List` / `All` / `Detail` / `Update` / `Delete` **共用同一份声明**——列表不可见的资源，
按 ID 同样不可见。逐条约束见 [auth-contract.md](./auth-contract.md) §5「数据读取」。

- 可见性等价：`List` 可见 ⇒ `Detail` / `Update` / `Delete` 可按 ID 访问；`List` 不可见 ⇒ 一律
  **`404`**（**MUST NOT** 用 `403` 区分「不存在」与「无权」）。
- 作用域无条件强制，**不因角色豁免**；`Create` 不在本语义内（归属由 `AuthUser` 填充）。
- 「无归属作用域」的资源 **MUST** 显式声明（`AuthScopes::none()`）并在装配处注明理由。

### List 端点行为

- **MUST** 接受 `page`（默认 1）和 `per_page`（默认 20）查询参数。
- **MUST** 自动过滤 `deleted_at IS NULL`。
- **MUST** 强制追加该资源声明的作用域过滤（查询参数无法覆盖）；未声明作用域的资源不追加
  任何归属过滤（显式声明，ADR-059 决策 4）。
- **MUST** 接受白名单声明字段作为等值过滤条件（从 query string 提取）。
- **MUST** 返回 `PaginatedResult<Vec<Dto>>`。

### All 端点行为

- 同 List 但不分页，返回全量匹配记录。
- **MUST** 过滤软删；作用域由调用方显式声明（**不再隐式追加 `tenant_id`**，ADR-059）。

### Detail 端点行为

- 按 `{id}` 路径参数查询。
- **MUST** 过滤 `deleted_at IS NULL`。
- **MUST** 追加该资源声明的归属作用域过滤（与 `List` 同源声明）。
- 资源不存在**或不可见** **MUST** 返回 `404`（两者同码，不泄露资源存在性）。

### Create 端点行为

- `make_active` 闭包接收 `(&AppState, &AuthUser, &RequestBody)`，返回 `ActiveModel`。
- **MUST** 调用 `req.auth()` 获取认证用户（无有效 token → 401）。
- 多租户表 **MUST** 从 `AuthUser.tenant_id` 填充 `tenant_id`，**MUST NOT** 从请求体读取。
  - **唯一例外**：`POST /tenant/rebind-user`（变更绑定，仅超级管理员）。其为跨租户平台操作，租户归属由操作方显式指定，不适用上述「从 AuthUser 取」规则。
- 绑定用户归属的资源（如 conversation）**MUST** 从 `AuthUser.user_id` 填充 `user_id`，**MUST NOT** 从请求体读取（ADR-016）。
- 成功返回 `200` + DTO（含自动生成的 `id` / 时间戳）。

### Update 端点行为

- `apply` 闭包接收 `(Model, &AuthUser, &RequestBody)`，返回 `ActiveModel`。
- 按 `{id}` 先查 Model（软删过滤 + 该资源声明的归属作用域过滤）；**未命中**（不存在**或不可见**）→ `404`。
- **MUST** 定位成功后才执行更新（**MUST NOT** 先定位再两段式判归属——那会产生 `403` 分支，破坏「不可见一律 404」）。
- 支持 Option 部分更新：未提供的字段保持原值。

### Delete 端点行为

- 按 `{id}` 先查 Model（软删过滤 + 该资源声明的归属作用域过滤）；**未命中**（不存在**或不可见**）→ `404`，**MUST NOT** 落到软删 / 硬删（越权删除不可逆）。
- 默认软删（`deleted_at = now`）。
- **MAY** 通过 `.hard_delete(true)` 切换硬删。
- 成功返回 `200` + 被删除资源的 DTO。

---

## 5. 当前已注册端点

### 认证（`/auth`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| POST | `/auth/login` | 公开 | 登录：校验密码，签发 JWT |

**请求**：`LoginRequest { username: String, password: String }`

**响应**：`LoginResponse { token: String, expires_in: i64, user: User }`

### 消息管理（`/message`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/message/list` | 需要 | 分页查询消息，支持 `conversation_id` 过滤 |
| GET | `/message/{id}` | 需要 | 查询单条消息 |
| POST | `/message/create` | 需要 | 创建消息 |
| PUT | `/message/{id}` | 需要 | 更新消息（role / content / token_count） |
| DELETE | `/message/{id}` | 需要 | 删除消息（软删） |

> **消息 content 格式**：`content` 字段是结构化的 `Vec<ContentBlock>` 数组（JSONB 存储），
> 不是扁平字符串。每个 block 有 `type` 标签（`text` / `tool_use` / `tool_result` / `reasoning` / `artifact`），
> 支持一条消息同时含文本和工具调用。`reasoning` 块存储 DeepSeek thinking mode 的推理内容（多轮对话需回传 API）。
> `artifact` 块为产物文件展示块（产物工具落盘后由 batch 末 workspace walker 扫描比对统一派发，删除了 write_file 即时登记绑定，ADR-028 决策 5 + ADR-034 + ADR-037；更新也派发一条 artifact 消息），载荷含
> `path`（workspace 相对路径）+ `suffix`（文件扩展名小写）+ `size`（智能单位大小字符串，如 `50B` / `32K` / `64M`）。
> 详见 `shared/schema/chat::ContentBlock`。
>
> **消息坐标字段**：`MessageRecord` 含可选字段 `batch: Option<i32>`（批次号，从 1 起；
> `None` = 未关联批次，如 system 消息 / 旧数据）与 `turn: Option<i32>`（**batch 内相对轮次**）。
> 老前端忽略未知字段即可兼容（serde 默认忽略未知字段）。
>
> **事件流坐标**：agent 流式事件（redis pub/sub，gateway 消费）载荷为 **AG-UI 事件 JSON**
> （ADR-007），扩展字段含 `sequence`（全局递增排序键）、`sessionId`、`turn`（batch 内相对轮次；
> 详见 [agent-contract.md](./agent-contract.md) §6）。`batch` 为内部坐标，不出现在 wire 载荷中。

### 对话管理（`/conversation`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/conversation/list` | 需要 | 分页查询对话（**仅本人名下、本租户内**，作用域强制且查询参数无法覆盖） |
| GET | `/conversation/{id}` | 需要 | 查询单条对话（归属校验：本租户 + 本人；不可见 / 不存在一律 `404`） |
| POST | `/conversation/create` | 需要 | 创建对话 |
| PUT | `/conversation/{id}` | 需要 | 更新对话（title / model_id / system_prompt；归属校验同上） |
| DELETE | `/conversation/{id}` | 需要 | 删除对话（软删；归属校验同上） |

> **归属校验（ADR-059）**：`/conversation` 的作用域为 `tenant_id + user_id`，在资源装配处
> **单点声明**，由 `List` / `Detail` / `Update` / `Delete` **共用**——列表不可见的对话，
> 详情 / 更新 / 删除同样不可见，一律返回 `404`（不以 `403` 区分「不存在」与「无权」）。
> **不因角色豁免**：`tenant_admin` / `super_admin` 在这三个按 ID 的接口上同样只能访问
> **本人名下**的会话（与 `/conversation/list` 的既有语义一致）。与 `/media` 的同租户管理员
> 豁免（ADR-028）差异**显式共存**，详见 [auth-contract.md](./auth-contract.md) §5。

> **创建对话不传 user_id**：`POST /conversation/create` 请求体仅含 `title` / `model_id` / `system_prompt` / `agent_id?`，不含 `user_id`——归属用户由 JWT `AuthUser.user_id` 自动填充（ADR-016）。
>
> **`model_id`（ADR-033 决策 5）**：创建对话请求体 `model_id?: i64`（雪花 ID 十进制）——`Some(id)` = 显式绑定该 `llm_models` 行；`None` = 不绑定，运行时走 `llm_models.is_default` 兜底（无默认模型 → 装配报错）。对应旧接口的字符串 `model` 字段，已在 DTO 中移除（存量会话 `model_id = NULL/0` 视同未绑定，走默认兜底）。
>
> **可选 `agent_id`**（ADR-032 决策 1）：请求体 `agent_id?: i64`（十进制）——`None` = 不绑定，保持现状装配；`Some(id)` = 该会话按绑定的 agent 装配 skill / mcp / model / custom_system_prompt。绑定 agent **MUST** 存在、`enabled = true` 且归属当前租户（`tenant_id == 当前租户`，agent 为租户级资产，同租户任意用户可绑定，不按 `owner_user_id` 隔离），否则创建返回校验错误；Disable 或异租户 agent 创建失败。
>
> **对话运行时字段**：Conversation DTO 包含运行时控制字段 `status`、
> `max_turns`（默认 0 = 无限制）/ `max_cost_usd`（默认 5.0）（预算上限）、`total_turns` / `total_cost_usd`（累计消耗）、
> `artifacts: Array<{ path: string; suffix?: string; size?: string }>`（会话级产物索引，`jsonb` 列映射，元素对齐 artifact 事件字段 `path` / `suffix` / `size`；由 batch 末 workspace walker 全量覆盖落库——每次以合并后全量替换 `conversations.artifacts`，天然按唯一 `path` 不重复，ADR-028 决策 5 修订 + ADR-034 + ADR-037）。
> 这些字段由 agent 运行时自动管理（详见 [agent-contract.md](./agent-contract.md)），创建时使用默认值。
>
> **`agent_id` 响应字段**：Conversation 响应体含 `agent_id?: string`（雪花 ID 序列化为 string，ADR-015；`null` = 未绑定 agent）。绑定后该会话后续每轮 `/chat` 均按该 agent 装配（ADR-032 决策 1），不随输入变化。
>
> **`total_turns` 语义不变**：会话级累计轮次（跨 batch 单调递增，ADR-006），不随 turn 归零变化。
>
> **status 状态流转**：`active`（创建）→ `running`（agent 执行中）→ `completed`（正常完成）/ `budget_exhausted`（预算耗尽）/ `waiting`（挂起待用户决策）/ `failed`（LLM 调用不可恢复错误）/ `stopped`（协作式停止，ADR-025——run 在安全点收口）。另外，**无未收口 job 但卡在 `running` 的残留会话**可由 `/chat/stop` 兜底强置 `stopped`（ADR-025 决策 4，worker 崩溃后的「永远 running」解除）。
> `error` 为预留状态。API 层只读取这些状态，**MUST NOT** 通过 Update 端点手动修改 `status` / `total_turns` / `total_cost_usd`。

### 租户管理（`/tenant`）

> **权限**：`/tenant` 前缀整体属于 `SUPER_ADMIN_PATHS`，仅超级管理员可访问（跨租户平台级操作）。

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/tenant/list` | 需要 | 分页查询租户，支持 `status` 过滤 |
| GET | `/tenant/{id}` | 需要 | 查询单条租户 |
| POST | `/tenant/create` | 需要 | 创建租户（根实体，无 tenant_id） |
| PUT | `/tenant/{id}` | 需要 | 更新租户（name / status） |
| DELETE | `/tenant/{id}` | 需要 | 删除租户（软删） |
| POST | `/tenant/rebind-user` | 需要 | 变更用户租户绑定（仅超级管理员）。请求体 `{ user_id, tenant_id }` 均为雪花 ID 字符串（前端 JS 精度限制，见 ADR-015），handler 内部解析为 i64；仅改 `tenant_id`，不改角色等其它字段；目标用户/租户均需存在，否则 404；ID 非数字返回 422 |

### 用户管理（`/user`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/user/list` | 需要 | 分页查询用户，支持 `group_id` / `status` 过滤 |
| GET | `/user/{id}` | 需要 | 查询单条用户 |
| POST | `/user/create` | 需要 | 创建用户（含密码哈希 + 角色，自定义 handler） |
| PUT | `/user/{id}` | 需要 | 更新用户（password / role / email / phone / display_name / group_id / status） |
| DELETE | `/user/{id}` | 需要 | 删除用户（软删） |

### 用户组管理（`/group`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/group/list` | 需要 | 分页查询用户组 |
| GET | `/group/{id}` | 需要 | 查询单条用户组 |
| POST | `/group/create` | 需要 | 创建用户组 |
| PUT | `/group/{id}` | 需要 | 更新用户组（name / description） |
| DELETE | `/group/{id}` | 需要 | 删除用户组（软删） |

### 访问日志（`/access-log`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/access-log/list` | 需要 | 分页查询访问日志，支持 `user_id` / `method` / `path` 过滤 |
| GET | `/access-log/{id}` | 需要 | 查询单条访问日志 |

### 智能体日志（`/agent-log`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/agent-log/list` | 需要 | 分页查询智能体日志，支持 `conversation_id` / `level` 过滤 |
| GET | `/agent-log/{id}` | 需要 | 查询单条智能体日志 |

### 记忆管理（`/memory`）

冷区 / 温区 / 热区三个区域共享相同的 CRUD 结构，通过 URL 路径前缀区分。

| 方法 | 路径模式 | 认证 | 说明 |
|------|----------|------|------|
| GET | `/memory/{zone}/list` | 需要 | 分页查询记忆，支持 `entity_id` / `entity_type` 过滤 |
| GET | `/memory/{zone}/{id}` | 需要 | 查询单条记忆 |
| POST | `/memory/{zone}/create` | 需要 | 创建记忆 |
| PUT | `/memory/{zone}/{id}` | 需要 | 更新记忆（entity_id / entity_type / key / value） |
| DELETE | `/memory/{zone}/{id}` | 需要 | 删除记忆（软删） |

> `{zone}` 取值：`cold` / `warm` / `hot`

### 技能管理（`/skill`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/skill/list` | 需要 | 分页查询技能列表（合并 tenant_id=0 平台级） |
| GET | `/skill/{id}` | 需要 | 查询单条技能详情 |
| POST | `/skill/create` | 需要 | 创建技能（JSON 直填 DB 字段，前端表单提交） |
| POST | `/skill/preview` | 需要 | 预览解析技能压缩包（multipart/form-data，zip 只解析校验不落库） |
| PUT | `/skill/{id}` | 需要 | 更新技能元数据（改 name 时同步重命名技能目录） |
| POST | `/skill/upload` | 需要 | 上传技能压缩包（multipart/form-data，zip 异步受理） |
| GET | `/skill/import/{id}` | 需要 | 查询技能导入任务状态（轮询，accepted 后可查最终结果） |
| DELETE | `/skill/{id}` | 需要 | 删除技能（软删 + 删文件目录） |
| PUT | `/skill/{id}/enable` | 需要 | 启用技能 |
| PUT | `/skill/{id}/disable` | 需要 | 停用技能 |

> **list 合并 tenant_id=0**：`GET /skill/list` 查询条件为 `tenant_id IN (auth.tenant_id, 0)`，合并平台级内置技能与租户技能（与标准 List View 的单值过滤不同）。
>
> **create 为 JSON 直填（前端表单创建流程）**：`POST /skill/create` 请求体 `SkillCreateRequest { name, description, base_dir(MUST), trust_level?, version?, author?, visibility?, allowed_tools? }`。`base_dir` 为 **MUST**，须携带 `POST /skill/preview` 返回的技能目录**相对路径** `{skills_dir}/{tenant_id}/{name}`（匹配 ADR-039 / worker 与运行时约定：`base_dir` 作为相对进程 cwd 解释，故**不做绝对路径要求**；仅需位于本租户 `{skills_dir}/{tenant_id}/` 内、目录名为 `{name}` 且目录已存在），落库时不再二次解析 zip。校验：`name` 必须合法（非空、长度限制、不能只含空格）、`description` 不能为空；同租
户下重名返回 422。成功插入 `agent_skills`（`source="tenant"`，`enabled=true`，`base_dir` 取请求字段，归属 `owner_user_id` 取 JWT），返回 `SkillApiDTO`。
>
> **preview 为 zip 解析预览（文件直接落盘，仅经 create 登记）**：前端创建流程第一步为 `POST /skill/preview`（multipart/form-data，字段 `file` = 单个 `.zip` 必传；`update_skill_id` = 可选文本字段，作为"更新已存在技能"的存在性信号）；服务端解压并做完整校验（`.zip` 后缀、zip-bomb 条目数上限 1000、单文件读取上限 50MB、缺 `SKILL.md` 拒绝、frontmatter 缺 `name` 拒绝、文件扩展名白名单、路径穿越防护），将 zip 内文件**直接落盘**到 `{skills_dir}/{tenant_id}/{name}/`，仅清理 staging 临时 zip。返回 `SkillPreviewResponse { name, description, version?, author?, trust_level, visibility, allowed_tools?, file_count, base_dir }`（`allowed_tools` 从 SKILL.md frontmatter 提取，`base_dir` 为落盘目录相对路径）。前端用返回值回填输入组件，二次编辑后把 `base_dir` 原样带回 `POST /skill/create` 落库（免二次解析）。校验失败返回 422。
>
> - **目录冲突语义**：目标目录 `{skills_dir}/{tenant_id}/{name}/` 已存在时——携带 `update_skill_id` 则**先删后写覆盖**（`remove_dir_all` 后再解压，避免残留旧版本文件）；未携带则该名称为新创建冲突，返回 422 提示先更新或删除旧技能。`update_skill_id` 仅作为覆盖开关信号，不校验其指向的 DB 记录。
>
> - **已知缺陷（待解决）**：
>   1. preview 将 zip 文件落盘到技能目录但**不做回收**；若用户预览后未确认创建（未调 create），会残留未登记的技能文件在 `{skills_dir}/{tenant_id}/{name}/`（`agent_skills` 无对应记录）。后续需补充孤儿技能文件的清理/重扫机制。
>   2. 携带 `update_skill_id` 时，预览即**先删后写**了新版本文件，但此时用户尚未确认提交（未调 create），出现"未确认就先覆盖了新版本"的情况，易让人感觉模块不可控。该缺陷现属可接受，后续需引入确认后原子提交/回滚机制。
>
> **update 为元数据更新**：`PUT /skill/{id}` 请求体 `SkillUpdateRequest { id, name?, description?, base_dir?, trust_level?, version?, author?, visibility?, allowed_tools? }`，`id` 与路径一致（雪花 ID string，ADR-015）。字段缺省则不更新（Option 部分更新）。目录定向两分支：①传入 `base_dir`（须来自 preview 返回的落盘目录，走与 create 同款校验：位于本租户 `{skills_dir}/{tenant_id}/` 内、目录名为 `{name}` 且目录已存在，**不做绝对路径要求**）→ 以传入值为准写入 `base_dir`，若同时改名则清除旧的 stale 目录；②仅元数据变更（改 `name`、未传 base_dir）→ 同步重命名技能目录 `{skills_dir}/{tenant_id}/{old_name}/` → `{name}/`。返回更新后的 `SkillApiDTO`。
>
> **upload 为 zip 异步受理（决策 ADR）**：`POST /skill/upload` 接收 `multipart/form-data`，字段为 `file`（单个 `.zip` 压缩包，必填）+ 可选 `description`。Gateway 仅做轻量受理：校验 `.zip` 后缀 → 落盘到 `skill-import-staging` 目录 → 插入 `skill_import_jobs`（`status=pending`）→ **立即返回** `SkillImportAcceptResponse { job_id, status: "accepted" }`。解压、白名单校验、SKILL.md 校验与 frontmatter `name` 提取、写入 `{skills_dir}/{tenant_id}/{name}/` 并落库 `agent_skills`，均由后台 worker 异步完成，**不阻塞主进程**。前端通过 `GET /skill/import/{id}` 轮询 `SkillImportStatusDto { job_id, status, skill_name?, file_count?, error_message? }`（`status` ∈ `pending | claimed | completed | failed`；`job_id` 按 ADR-015 序列化为 string）。
>
> **preview / upload 为非标准端点**：仅 `POST /skill/preview` 与 `POST /skill/upload` 为 multipart 请求，超出 Endpoint 框架的 `Body: DeserializeOwned` 约束，在 `router.rs` 中手动注册路由（openapi 文档由 `#[utoipa::path]` 存根补齐）。`/skill/create` / `/skill/{id}`（PUT）等其余 skill 端点均经 `skill` Namespace 的 Endpoint 框架自动注册。`openapi.yaml` 由 `gen-doc` 统一生成，上述新增端点与 `allowed_tools` 字段会自动体现。

### MCP server 管理（`/mcp`）

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/mcp/list` | 需要 | 分页查询 MCP server 列表（合并 tenant_id=0） |
| GET | `/mcp/{id}` | 需要 | 查询单条 MCP server 详情 |
| POST | `/mcp/create` | 需要 | 注册 MCP server（连接测试 + 加密落库） |
| DELETE | `/mcp/{id}` | 需要 | 删除 MCP server（软删） |
| PUT | `/mcp/{id}/enable` | 需要 | 启用 MCP server |
| PUT | `/mcp/{id}/disable` | 需要 | 停用 MCP server |
| GET | `/mcp/{id}/inspect` | 需要 | 重新握手并返回工具清单 |

> **list 合并 tenant_id=0**：同 skill list，查询条件为 `tenant_id IN (auth.tenant_id, 0)`。
>
> **create 连接测试**：`POST /mcp/create` 先做一次性 MCP 握手（initialize + tools/list）验证可达性，失败返回 422；成功后加密 auth_secret 落库。密钥明文 **MUST NOT** 入库或入日志。请求体 `CreateMcpRequest` 含可选 `transport?` 字段（`auto | streamable_http | sse`，缺省 `auto` 运行时探测；`auto` 先 GET 探测传输形态，`streamable_http`/`sse` 强制指定不探测，非法值 400）。
>
> **tools 工具清单缓存**：`POST /mcp/create` 与 `GET /mcp/{id}/inspect` 握手时拉取 `tools/list` 并回写 `agent_mcp_servers.tools`（JSONB 缓存，元素为 `McpToolInfo`）；`/mcp/list`、`/mcp/{id}` 及 agent 绑定的 `McpApiDTO` 中的 `tools` 字段即此缓存，**可能过期**于实时握手，`inspect` 为实时校验并刷新。`McpToolInfo` 含 `name` / `description` / `input_schema`（工具参数 JSON Schema，`tools/list` 直通；无则为 null）。`McpApiDTO` 的 `id` 为雪花 ID，序列化为 string（ADR-015，见 §6）。
>
> **enable / disable / inspect 为非标准端点**：PUT 无请求体与 inspect 需独立 axum handler，在 `router.rs` 中手动注册路由。

### Agent 定义管理（`/agent` 、`/skill` / `/mcp` 可见性）

资源可见性（ADR-031 §12）：`skill` 支持 `private | tenant | global`（global 上市场）；`mcp` 仅 `private | tenant`，**强拒 global**（不上市场）。

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/agent/list` | 需要 | 分页查询 agent 定义（合并 tenant_id=0 平台级），item 含绑定 skill/mcp 轻量摘要 |
| GET | `/agent/{id}` | 需要 | 查询单条 agent 定义详情（含完整绑定集，`SkillApiDTO[]`/`McpApiDTO[]` 含 tools） |
| POST | `/agent/create` | 需要 | 创建 agent 定义（owner=当前用户；`model_id?: i64` 显式绑定，`None` = 未绑定 → 装配期报错，ADR-032 决策 3 / ADR-033 决策 5） |
| PUT | `/agent/{id}` | 需要 | 更新 agent 定义（非空字段，含 `model_id`） |
| DELETE | `/agent/{id}` | 需要 | 删除 agent 定义（软删 + 级联软删绑定） |
| PUT | `/agent/{id}/skill/{skill_id}` | 需要 | 绑定 skill 到 agent（可见性门槛判定） |
| DELETE | `/agent/{id}/skill/{skill_id}` | 需要 | 从 agent 解绑 skill（软删绑定行） |
| PUT | `/agent/{id}/mcp/{server_id}` | 需要 | 绑定 mcp server（仅本租户，强拒 global） |
| DELETE | `/agent/{id}/mcp/{server_id}` | 需要 | 从 agent 解绑 mcp server |
| GET | `/agent/{id}/def` | 需要 | 装配只读视图（agent 定义 + 绑定 skill/mcp 元数据） |
| GET | `/agent/{id}/skills` | 需要 | 绑定的 skill 列表（`SkillApiDTO[]` 含雪花 ID，供展示/解绑） |
| GET | `/agent/{id}/mcps` | 需要 | 绑定的 mcp server 列表（`McpApiDTO[]` 含雪花 ID，供展示/解绑） |
| PATCH | `/skill/{id}/visibility` | 需要 | 设置 skill 可见性（body：`{"visible":"private|tenant|global"}`） |
| PATCH | `/mcp/{id}/visibility` | 需要 | 设置 mcp 可见性（body：`{"visible":"private|tenant"}`，拒绝 global） |

> **绑定入口 = 可见性门槛**（ADR-031 §12.2）：`bind skill` 允许「自有 Private / Tenant / Global（跨租户市场可绑）」——Private 且非本人/平台所有 → **403**；`bind mcp` 强拒 `global`（**422**）并限定 `tenant_id == auth.tenant_id`（**403**）。
>
> **owner / 租户隔离**：所有 agent 操作 `tenant_id = auth.tenant_id`、owner 维度 `owner_user_id = auth.user_id || 0(平台)`；越权 → **403**。
>
> **create 唯一性**：同租户 + 同 owner 下 agent `name` 唯一，重复 → **422（Validation）**。
>
> **get_def 为独立 handler**：`GET /agent/{id}/def` 复用 `AgentDef` DTO（meta + skills + mcps），仅供只读查看能力面，不触碰 LoopEngine 运行时。
>
> **list/detail 响应绑定集**：`GET /agent/list` 的 item 与 `GET /agent/{id}` 均含 `skills` / `mcps` 字段——list 为轻量摘要（`AgentSkillBrief[]` / `AgentMcpBrief[]`，仅 id + 展示字段），detail 为完整 DTO（含 tools 缓存）；绑定集中的雪花 ID 均序列化为 string（ADR-015），供前端解绑/详情定位。绑定缺失（原资源被删）时该资源跳过，单点不阻断。
>
> **可见性不改变加载**：`visibility` 只决定「用户是否有入口可关联该资源」，不影响运行时装配（装配只看绑定集与 `enabled`）。

### LLM 资源管理（`/llm`，仅超级管理员）

> **权限**：`/llm` 前缀整体属于 `SUPER_ADMIN_PATHS`，仅超级管理员可访问（ADR-033：LLM provider/model 详读写为平台级操作）。
> **读写分置**（ADR-033 决策 2/3）：gateway 进程仅加载 RSA 公钥（`AppState.llm_pubkey_pem`，来自配置 `[llm] public-key-pem`），创建 / 更新 provider 时对 `api_key` 明文加密后落库，**密文绝不回显**——「能写不能读」硬隔离；agent/worker 进程仅加载私钥（`[llm] private-key-pem`）解密装配，不持公钥。

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| POST | `/llm/providers` | 需要（超管） | 创建 LLM 提供方（公钥加密 api-key 落库） |
| GET | `/llm/providers` | 需要（超管） | 分页查询提供方列表（平台级，非租户隔离，超管全量可见） |
| GET | `/llm/providers/{id}` | 需要（超管） | 查询单个提供方详情 |
| PUT | `/llm/providers/{id}` | 需要（超管） | 更新提供方（提供 `api_key` 时重新加密落库，否则保留原密文） |
| DELETE | `/llm/providers/{id}` | 需要（超管） | 删除提供方（软删；**允许**其下仍有模型，运行时解析该模型将因 provider 缺失报错） |
| POST | `/llm/models` | 需要（超管） | 创建 LLM 模型（校验 provider 存在，否则 422） |
| GET | `/llm/models` | 需要（超管） | 分页查询模型列表 |
| GET | `/llm/models/{id}` | 需要（超管） | 查询单个模型详情 |
| PUT | `/llm/models/{id}` | 需要（超管） | 更新模型（可选改 model_name / provider_id，改 provider 时校验存在） |
| DELETE | `/llm/models/{id}` | 需要（超管） | 删除模型（软删） |
| POST | `/llm/models/{id}/default` | 需要（超管） | 设为全局默认兜底模型（单事务「先全量清 false 再置单条 true」，保证唯一默认，ADR-033 决策 6） |

**请求 / 响应**：
- `POST /llm/providers` 请求体 `CreateProviderRequest { name, base_url, provider, api_key }`（`api_key` 为明文入参，落库前加密）；响应 `ProviderMeta { id: string, name, base_url, provider }`（不含 api-key 明文字段）。
- `PUT /llm/providers/{id}` 请求体 `UpdateProviderRequest { name?, base_url?, provider?, api_key? }`（全字段可选）。
- `POST /llm/models` 请求体 `CreateModelRequest { model_name, provider_id }`；响应 `ModelMeta { id: string, model_name, provider_id: string, is_default: bool }`。
- `PUT /llm/models/{id}` 请求体 `UpdateModelRequest { model_name?, provider_id? }`。
- `POST /llm/models/{id}/default` 无请求体；响应 `ModelMeta`。
- 雪花 ID（`id` / `provider_id`）**MUST** 序列化为 string（ADR-015）。
- 删除模型 `{id}` 不存在 → 404；创建 / 更新 model 关联的 provider 不存在或软删 → 422（Validation）。

### 模型选项（`/models`，登录用户可见）

> **最小暴露**（ADR-033 决策 4）：独立路由，不走 `/llm` 超管前缀（避免被超管白名单误挡）。供前端模型选择控件的只读精简列表，联查 `llm_models` ⋈ `llm_providers`，仅软删过滤。llm 资源为**平台级全局**（非租户隔离），各租户登录用户看到的模型选项一致（本平台不提供 BYOK）。

| 方法 | 路径 | 认证 | 说明 |
|------|------|------|------|
| GET | `/models` | 需要 | 返回模型选项列表 `Vec<ModelOption>` |

> 响应元素 `ModelOption { model_id: string, model_name, provider_name }`（三字段，雪花 `model_id` 序列化为 string，ADR-015）。provider 缺失（被删）的 model 跳过不返回。

### 智能体对话（`/chat`）

Chat 端点不经过声明式 Endpoint 框架，直接注册为 axum handler：`POST /chat` 返回 JSON 受理响应（纯触发，ADR-026），`GET /chat/stream` 返回 SSE 事件流。

| 方法 | 路径 | 认证 | Content-Type | 响应 |
|------|------|------|-------------|------|
| POST | `/chat` | 需要 | application/json | `200 application/json`（ChatAcceptResponse 受理响应） |
| POST | `/chat/stop` | 需要 | application/json | `200 JSON {status, message}` |
| GET | `/chat/stream` | 需要 | — | `text/event-stream` (SSE) |
| GET | `/chat/health` | 需要 | — | `200 {"status":"ok"}` |

**POST /chat 请求体**：AG-UI `RunAgentInput`

```json
{
  "threadId": "42",
  "runId": "run_abc (optional)",
  "messages": [{"role": "user", "content": "你好"}],
  "resume": [{"interruptId": "xxx", "status": "resolved", "payload": "..."}] (optional)
}
```

> **`messages[].content` 格式（ADR-053，兼容两种形态）**：
> - **旧格式（保留兼容）**：纯字符串，如 `"content": "你好"` → 服务端包装为单个 text 块。
> - **新格式（AG-UI content blocks）**：对象数组，支持 `text` / `file` 块，如：
>   ```json
>   "content": [
>     { "type": "text", "text": "帮我看看这个文件" },
>     { "type": "file", "path": "uploads/report.md" }
>   ]
>   ```
>   `file` 块的 `path` 为 `POST /upload/{conversationId}` 返回的 workspace 相对路径（ADR-053）。
>   服务端把 file 块转为提示文本引导模型调 `read_file` 工具读取分析（模型侧 `content` 存储为
>   `ContentBlock` 数组，`file` 块序列化为 `{"type":"file","path":"..."}`）。

**POST /chat 响应**：`200 application/json`——JSON 受理响应（ADR-026 纯触发，不再返回 SSE 流）：

```json
{ "conversationId": "7493858466738606083", "jobId": "7493858466738606112", "status": "accepted", "jobType": "run" }
```

> `conversationId` / `jobId` 为雪花 ID，**MUST** 序列化为 string（ADR-015，见 §6）；`status` 恒为 `"accepted"`（受理语义，job 在队列中实际状态为 `pending`）；`jobType` 为 `"run"` / `"resume"`。

> **POST /chat 流程**：
> 1. Gateway 鉴权后校验 conversation 归属（tenant + user + 软删）与状态：
>    - `running`：拦截（防并发，422）
>    - `waiting` + 非 resume 请求：拦截（422，提示"待回答问题需先回答"）；`waiting` + resume 请求放行走恢复流程
>    - **存在未收口 job（pending / claimed，含 run 执行中）**：拦截（422，决策 9——running 拦截之外的双提交闭合，与 `/chat/stop` 写标志共用「存在未收口 job」判定，同一查询点同一语义）
> 2. **入队清除取消标志**（决策 8）：全部校验通过、写入 job 前执行一次 Redis `DEL agent:cancel:{conversation_id}`（run 与 resume 两类 job 统一处理）——清除失败 → 500 可重试（fail-closed，保决策 5「入口 DEL 只消费本次入队之后写入的合法停止标志」论断）。**POST /chat 因此依赖 Redis 可用性**（Redis 已是事件流核心依赖，失败语义明确：5xx 可重试）
> 3. 任务写入 `agent_run_jobs` PG 队列表（`status = pending`）
> 4. 返回 JSON 受理响应 `ChatAcceptResponse`（不再返回 SSE 流；事件订阅走 GET /chat/stream）
> 5. Worker 进程消费 PG 队列执行 LoopEngine 并通过 Redis pub/sub 发布 AG-UI 事件
>
> **字段映射**：
> - `threadId` = conversation_id 十进制字符串
> - `messages` 末条 user 消息 content → `input_text`（完整历史从 DB 加载）。**file 块路径提示仅进 LLM 提示词**（ADR-053 决策 6 修订）：服务端**落库保存原始块原样**（不掺拼接文本，前端按用户输入展示）；`input_text`（发给 worker 的 LLM 提示词）在派生时自动补齐——含 `file` 块时：已有 text 块 → 拼接 `用户上传文件在：{路径}`；无 text 块（缺省）→ 兜底 `用户传了个文件在{路径}但是什么都没说`。补齐后的 `input_text` 非空（纯 file 消息也正常触发，batch 语义完整），但**不写入 messages 表**。
> - `resume` 存在 → `job_type = "resume"`（走挂起恢复流程）
> - `tools` / `state` / `context` / `forwardedProps` → 接收并存储到 `job.extra`，当前不消费
> - `runId` / `parentRunId` → 存储为 `run_id_hint`（agent 实际 runId 由 sink 分配）

**GET /chat/stream 查询参数**：`conversation_id`（必填，十进制字符串）

> **GET /chat/stream 流程**（ADR-026 订阅端点 + ADR-049 运行态补发，无副作用、幂等可重入）：
> 1. `conversation_id` 必填（query 参数）：缺失 → 400（axum Query 提取器拒绝，handler 未执行）、非数字 → 422（handler 内 Validation）；**不支持下空参隐式建会话**（新会话由前端显式调用既有 `POST /conversation/create`）
> 2. 鉴权 + conversation 归属校验（tenant + user + 软删，同 POST /chat）
> 3. 订阅建立后先推送一条订阅就绪 RAW 事件
>    （`{ "type": "RAW", "event": { "type": "subscription-ready", "conversationId": "..." }, "source": "gateway" }`）
> 4. 依据会话 `status` 分派补发（**运行态 = `status == "running"`**）：
>    - **运行态**：**必发**一条 `RUN_STARTED`（runId 与实时一致）——流内自含 `RUN_STARTED` 则直接原样重放整流取正确 runId；流内无（run 内第 N turn）或流空则用 run 元数据（`agent:runmeta:{conversation_id}`）构造。随后将未落盘单 turn 事件流（Redis Stream `agent:stream:{conversation_id}`）按序**原样重放**，再从最后 entry id 之后 **XREAD 切实时增量**，收到 `RUN_FINISHED` / `RUN_ERROR` 后关闭。
>    - **非运行态**：**不补发**（补发仅针对运行态；前端经 REST 拉取已落盘历史），但仍**实时 XREAD 转发**——从订阅时刻「之后」的新事件起读。这保证「先建 SSE 再 POST /chat」的常态链路也能收到 run 开始后的实时流；run 启动时 agent 产出的首条 `RUN_STARTED` 会作为增量被原样转发。
4a. **turn 流清理策略（ADR-051）**：turn 落库后 agent **不再立即 DEL** `agent:stream:{conversation_id}`，而置 **60s 短 TTL** 让流自然过期——给 gateway XREAD 留出读走 turn 末尾收尾事件（`tool-call-result` / `tool-call-end`）的窗口，避免 DEL 抢占而吞事件。新 turn 首个事件发布前 agent 先 DEL 重建当前流，隔离已结束 turn（防 TTL 被新 turn XADD 续期、防跨 turn 混流）。60s 保留期内订阅运行态可能重放已落库旧 turn 残留事件，前端 reducer 幂等去重，不重复展示工具调用。
5. **不发送 `MESSAGES_SNAPSHOT`**：已落盘历史消息不外发（当前 turn 未落盘 delta 才在补发范围），历史由前端 REST 拉取。
6. 断线后可任意重订阅（订阅端点无副作用、幂等可重入）；运行态下订阅建立时按上述规则补发未落盘事件，非运行态不补发。
>
> **事件通道与多实例**：实时与补发同源 Redis Stream；多 gateway 实例经由独立 XREAD（**无 consumer group**，广播语义）各收全量。XREAD 短阻塞轮询（连接快速归还共享池）。
>
> **SSE 保护**：
> - keep_alive：15s 间隔发送 SSE comment 防代理超时
> - 无 idle 超时假 `RUN_ERROR`：订阅与发送解耦后，"无事件"是订阅通道合法常态（worker 感知职责由 POST 受理响应 + 前端发送侧超时承担）
> - 连接 / 订阅失败发送真实 `RUN_ERROR` 后关闭
> - 客户端断开 → 后台 send 失败即退出（Redis 事件流由 TTL 兜底回收）
>
> **Interrupt 出参 schema**（`RUN_FINISHED { outcome: { type: "interrupt", interrupts: [...] } }`）：
>
> 每个 interrupt 对象遵循 AG-UI 官方 Interrupt schema，按 Reason taxonomy 分类：
>
> | reason | 触发场景 | toolCallId | responseSchema | metadata |
> |--------|----------|------------|----------------|----------|
> | `input_required` | `ask_user` 工具——agent 需要用户输入才能继续 | None | 按提问类型生成（见下） | 透传工具原始参数（question / type / options） |
> | `tool_call` | 其他工具的 Hook Suspend——绑定特定工具调用，等待审批 | must be set | None | 透传工具原始参数 |
>
> responseSchema 提问类型映射：
> - `single_select`：`{ type: "string", enum: [...] }`
> - `multi_select`：`{ type: "array", items: { type: "string", enum: [...] } }`
> - `text`（默认）：`{ type: "string" }`
>
> 客户端在新 run 的 `RunAgentInput.resume` 中回复（见 agent-contract.md §6 流式事件映射表）。

### 产物文件下载（`/media`）

产物文件传输端点（ADR-028 Q1）——不经过声明式 Endpoint 框架（返回文件字节而非 JSON），直接注册为 axum handler。

| 方法 | 路径 | 认证 | 响应 |
|------|------|------|------|
| GET | `/media/{conversation_id}/{path}` | 需要 | 产物文件内容（Content-Type 按扩展名静态 MIME 表） |

- `path` 为 workspace 相对路径（可含子目录），与 artifact 事件 / `conversation.artifacts` 存储一致；前端由 SSE 单发产物事件（载荷含 `path` / `suffix` / `size`）或 `Conversation.artifacts`（元素含 `path` / `suffix` / `size`）拿到路径后拼 `GET /media/{threadId}/{path}`。
- **鉴权**：JWT（`/media` 非公开路径）+ 会话归属（conversation 存在 + tenant_id 匹配 + user_id 匹配，管理员豁免见 [auth-contract.md](./auth-contract.md)）。
- **安全**：路径越界（`..` 穿越 / workspace 外绝对路径）→ 404；类型不在产物**展示**白名单（md / json / html / svg / pptx / ppt / xlsx / xls / pdf / docx / doc，排除 ts/tsx/js/py/pyc 脚本类，ADR-044）→ 404；文件不存在 → 404。错误统一不泄露路径存在性。
- workspace 目录派生规则与 agent 一致：`{workspace_root}/conv-{conversation_id}/`。

### 用户文件上传（`/upload`，ADR-053）

用户上传文件到会话工作空间的独立 axum handler（multipart/form-data，不经过声明式 Endpoint 框架）。

| 方法 | 路径 | 认证 | 请求 | 响应 |
|------|------|------|------|------|
| POST | `/upload/{conversation_id}` | 需要 | multipart/form-data（字段 `file`，单个文件） | `200 application/json`（UploadFileResponse） |

- **流程**：前端先上传文件拿到 `path`，再在 `POST /chat` 的 `messages[].content` 里放 `{ "type": "file", "path": "..." }`，AI 据此调 `read_file` 读取分析。
- **鉴权**：JWT + 会话归属（conversation 存在 + tenant_id 匹配 + user_id 匹配，管理员豁免对齐 `/media`）。
- **落盘位置**：`{workspace_root}/conv-{conversation_id}/uploads/<文件名>`；返回的 `path` 为 workspace 相对路径（如 `uploads/report.md`）。
- **产物隔离**：`uploads/` 目录**不参与** agent 产物登记（workspace walker 排除，ADR-053 决策 7）——上传材料非 agent 产物，不进入 `conversation.artifacts`。
- **响应体**：`UploadFileResponse { path: string, filename: string, size: string }`。
- **安全**：文件名仅保留 basename（防路径注入）+ `resolve_workspace_path` 越界防护 + 扩展名白名单（`ALLOWED_ARTIFACT_EXTENSIONS`，同 `write_file` 写入口径）+ 单文件 10MB 上限 + 重名追加雪花 ID 后缀防覆盖。
- **传输层 body 上限**：本端点与 `POST /skill/upload`、`POST /skill/preview` 同组 multipart 子路由，统一抬高请求体上限为 **100MB**（`DefaultBodyLimit::max(100MB)`，axum Multipart 默认仅 2MB）——故 >2MB 的用户文件 / 技能包（如 html-report.zip）可上传；单文件 10MB 上限仍由 handler 内校验，与传输层无关。

### `/chat/stop` 停止语义（ADR-025）

**请求体**：`ChatStopInput { threadId: string }`（threadId = conversation_id 十进制字符串，ADR-015）

**响应**：`ChatStopResponse { status: string, message: string }`——幂等，无论何种分支均 `200`。

| status | 语义 | 副作用 |
|--------|------|--------|
| `accepted` | 存在未收口 job（pending / claimed，含 run 执行中）→ 已写入取消标志 `agent:cancel:{conversation_id}`（带 TTL），run 在下一安全点（入口 / 轮头 / LLM chunk）收口 | 写 Redis 标志 |
| `accepted` | `conversation.status == "running"` 且无未收口 job（卡死态，worker 崩溃/异常残留，run 不会再来收口）→ 兜底强置 `stopped` 解除「永远 running」 | 写 DB（`status` → `stopped`） |
| `waiting_hint` | `conversation.status == "waiting"` → 无未收口 run 可停，提示走 resume 决策取消挂起 | **不写标志**（防误停 resume 后 run） |
| `noop` | 空闲 / 已结束（active / completed / stopped / failed / budget_exhausted）且无未收口 job → 无 run 可停 | **不写标志**（防残留标志误伤后续 run） |

> `accepted` 覆盖两类已生效的停止场景：写取消标志（有未收口 job）与 DB 强置 `stopped`（`running` 卡死态）。区分信息在 `message` 文案中给出（「已受理停止请求…」/「检测到 run 异常残留，已强制结束会话」）。`running` 为唯一被兜底改写的卡死态，`active`/终态不越权改写。

- **归属校验同 `/chat`**：tenant_id 过滤（404 防跨租户探测）+ user_id 匹配（401）+ deleted_at 过滤。
- **幂等**：`set_cancel_flag` 为幂等 SET（覆盖同值）；重复 stop、stop 与自然完成竞态均有确定性语义（标志由入口消费 / 收口删除 / TTL 三重处置）。
- **Redis 故障**：写入失败 → `500`，用户可重试（run 不受影响继续——入口消费失败 fail-open）。
- **已知限制（waiting 两步语义）**：waiting 会话 stop 仅返回提示，取消挂起须先 `resume` 提交决策，run 运行中再次 stop 才真正停止——响应 `message` 如实描述，不伪装成「已停止」。

### Worker 消费行为

- Worker 进程（`mas worker`）轮询 `agent_run_jobs` 表，claim pending job 后执行。
- claim 使用 `FOR UPDATE SKIP LOCKED`，多 worker 实例安全。
- `job_type = "run"` → 调用 `AgentSession::chat(input_text)`。
- `job_type = "resume"` → 解析 `resume_payload`（AG-UI ResumeEntry）→ 调用 `AgentSession::resume(decisions)`。
- LoopEngine 通过 RedisStreamSink 自动发布 AG-UI 事件到 `agent:stream:{conversation_id}`。
- 完成后标记 job `completed`（含 Suspended）；失败标记 `failed` + error_message。
- 启动时自动重置 stale 状态：claimed job 超过 30 分钟标记 failed；running conversation 超过 30 分钟重置为 active。
- SIGINT 优雅退出：停止轮询，等待所有 in-flight job 完成后退出。

---

## 6. 响应格式

### 成功响应

所有成功响应 **MUST** 返回 `200 OK` + `Content-Type: application/json`，响应体为 `Serialize` 结构的 JSON。

### 分页响应

```json
{
  "items": [...],
  "total": 100,
  "page": 1,
  "per_page": 20,
  "total_pages": 5
}
```

### DTO 剥离保证

- 所有对外 DTO **MUST NOT** 包含 `deleted_at`（内部软删字段）。
- `User` DTO **MUST NOT** 包含 `password_hash`（敏感信息）。
- **LLM 密钥**（ADR-033）：`ProviderMeta` / `ModelMeta` **MUST NOT** 包含 `api_key` 明文或 `api_key_ciphertext` 密文；api-key 明文仅作为 `CreateProviderRequest` / `UpdateProviderRequest` 入参出现，落库前加密，**MUST NOT** 出现在响应、日志、错误信息。
- DTO 与 Entity 之间的转换通过 `model_dto!` 宏显式声明字段映射。

### 雪花 ID 序列化保证（ADR-015）

- 所有响应 DTO 中的**雪花 ID 字段**（主键与外键，量级超 2^53）**MUST** 序列化为 JSON **string**，不得以数字形式返回前端。
  - 约束根源：JavaScript `Number.MAX_SAFE_INTEGER`（2^53−1）无法精确表示 19 位雪花 ID（~10^18），数字传输会精度截断。
  - 涉及字段示例：`id` / `tenant_id` / `user_id` / `conversation_id` / `entity_id` / `group_id` / `source_conversation_id` 等。
- **时间戳字段**（`created_at` / `updated_at` / `expires_at`，毫秒级 i64）与**小整数字段**（`turn` / `batch` / `token_count` / `status_code` / `expires_in` 等）**MUST NOT** 转为 string，保持数字类型。
- 雪花 ID 在 `shared/schema/` 层统一使用 **`SnowflakeId` 新类型**（`Serialize` 恒序列化为 string / `Deserialize` 兼容 string|number）；凡 `id` / `*_id` 字段（含 `Option<>`）**MUST** 声明为 `SnowflakeId`，禁止裸 `i64`。`model_dto!` 宏经 `.into()` 收敛 i64→SnowflakeId，`From<i64>` / `From<SnowflakeId> for i64` 与 DB 层互转。
- OpenAPI schema 生成时，`SnowflakeId` 实现 `PartialSchema` 渲染为 `type: string`（等价 `value_type = String`），确保 Swagger 文档类型正确。
- **SSE 流（GET `/chat/stream`）例外**：gateway SSE 桥接原样转发 redis 上的 AG-UI wire 事件（`AguiEnvelope`），其 ID 类字段（`threadId` / `runId` / `messageId`）天然为 String，**无需额外处理**；agent 内部信封 `StreamEventEnvelope`（含 SnowflakeId `conversation_id`）在 PUBLISH 前已被翻译，不到前端。
- **POST /chat 受理响应（非例外）**：`ChatAcceptResponse` 的 `conversationId` / `jobId` 为雪花 ID，**MUST** 序列化为 string（ADR-015 / ADR-026，见 §5）。

---

## 7. 路由注册契约

### Group + Endpoint 模式

```rust
Group::new("message", "消息管理接口", "/message")
    .endpoint(list)
    .endpoint(detail)
    .endpoint(create)
    .endpoint(update)
    .endpoint(delete)
```

- 每个资源组 **MUST** 在 `router.rs` 的 `build_router()` 中的 `namespaces` 列表里注册。
- 路径前缀（如 `/message`）由 Group 定义，端点路径（如 `/list`）由 View 定义，拼接为完整路径 `/message/list`。

### 路径参数

- 路径参数 **MUST** 使用 axum 0.8 的 `{id}` 语法（花括号）。
- 框架自动提取到 `HashMap<String, String>`，handler 通过 `req.path::<T>()` 按需反序列化。

---

## 8. OpenAPI 文档

### 在线文档（Swagger UI）

Gateway 启动后提供交互式 API 文档界面：

| 路径 | 说明 | 认证 |
|------|------|------|
| `/swagger-ui` | Swagger UI 交互式文档 | 公开 |
| `/api-docs/openapi.json` | OpenAPI 3.0 JSON spec | 公开 |

- 所有 Namespace 的 OpenAPI spec 在启动时合并为一份完整文档。
- Swagger UI 路径在 JWT 白名单中（无需 token 即可访问）。

### 生成规范

- 每个端点 **SHOULD** 生成 OpenAPI 文档条目（通过 `EndpointDoc` trait）。
- List 端点 **MUST** 为白名单字段生成查询参数描述。
- 所有 Schema **MUST** 实现 `ToSchema`（utoipa）。
- `/chat`、`/chat/stop`、`/chat/stream`、`/chat/health` 绕过 Namespace 框架（JSON 受理响应 / SSE 流式响应），其 OpenAPI 条目 **MUST** 在 `build_openapi()` 中通过独立的 `#[derive(OpenApi)]` 存根（`ChatOpenApi`）手动合并，保证 Swagger UI 与离线 spec 都覆盖这四个端点。

### 离线生成（gen-doc CLI）

`fac gen-doc` 子命令在不启动 HTTP server、不连接数据库的前提下，离线生成完整的 OpenAPI 文档。

| 用法 | 输出 |
|------|------|
| `fac gen-doc` | 默认写入当前目录 `openapi.yaml` |
| `fac gen-doc -o openapi.json` | 按扩展名（`.yaml`/`.yml`/`.json`）决定格式 |
| `fac gen-doc -o docs/api.yaml` | 写入指定路径 |

- **MUST** 复用 `gateway::router::namespaces()` 与 `build_openapi()`，保证离线生成的 spec 与运行时 Swagger UI 展示的内容完全一致。
- `build_openapi()` 会为每个 operation 追加鉴权元数据（`x-auth` 扩展 + 非 public 端点的 `security: [{bearer_jwt: []}]` + `components.securitySchemes.bearer_jwt`，ADR-029 方案 A，纯追加不改既有内容），Swagger UI 与离线 spec 输出一致；该元数据的取值规则与维护流程见 §10「Doc MCP 服务」。
- **MUST NOT** 在生成过程中启动网络监听或访问数据库——纯静态生成，便于 CI 校验文档漂移。
- 路由清单（`namespaces()`）是 Namespace 资源的单一事实来源：新增资源只需在此函数追加，在线/离线两路输出同步生效。
- `/chat` / `/chat/stop` / `/chat/stream` / `/chat/health` 不进 `namespaces()`，其文档存根独立维护在 `router.rs` 内。

---

## 9. 内部 Schema 类型（非 HTTP API DTO）

`shared/schema/mcp.rs`（ADR-009）定义 MCP server 元数据类型（`McpAuthType` / `McpServerStatus` / `McpServerMeta`），用于 CLI 管理（`mas mcp`）和 agent 首 turn 装配。这些类型 **不经过** HTTP API 暴露，行为契约见 `agent-contract.md` §9「MCP 扩展」。

---

## 10. Doc MCP 服务（ADR-029）

> 独立应用层服务，`cargo run doc-mcp-server` 启动；以 openapi.yaml 为唯一真相源，
> 仅 Streamable HTTP 传输（端点 URL = `http://{host}:{port}/mcp`）。

- **数据源**：`[doc-mcp].openapi-path` 指向的 openapi.yaml（由 `fac gen-doc` 生成）。
  - 启动时加载解析，失败 **MUST** 报错退出并提示先执行 `fac gen-doc`（不静默降级）。
  - 接口变更流程 = 重新 gen-doc → 重启服务，MCP 代码零改动（不做热更）。
- **工具契约**：
  - `list_endpoints`：入参 tag / path / method / keyword / limit（全可选，默认 50 上限 200）；
    返回 { total, items: [{method, path, tag, operation_id?, summary?, auth?}] }。
  - `get_endpoint`：入参 method（必填）+ path（必填，`(method, path)` 唯一标识）；
    返回完整契约：parameters / request_body / responses（schema 已递归展开）+ auth。
  - `get_schema`：入参 name（必填）+ depth（默认 5 上限 10）；
    返回自包含 JSON 树（`$ref` 递归展开）；循环引用 / 缺失 ref 处保留 `$ref` 并带
    note 标注（`circular` / `missing`），达到 depth 上限处仅保留 `$ref`（不带 note，
    供客户端二次 `get_schema` 继续下钻）。
  - `get_server_info`：无参；返回 spec 标题 / 版本 / 更新时间 / 端点与 schema 计数 / tag 清单。
  - 未命中兜底：`get_endpoint`（(method, path) 无匹配）与 `get_schema`（名称无匹配）
    返回 `{ error, hint, suggestions }` 提示结构（不抛协议级错误），suggestions 为
    相似路径 / 相似 schema 名称，最多 5 条。
- **安全基线**：默认监听 `127.0.0.1:8081`（端口避开 gateway 8080）；仅暴露接口契约
  （不含业务数据与密钥）；服务自身强鉴权为可配置后置项（本阶段不提供）。
  - 内网接入（用户已确认方案 B）：`[doc-mcp].host` 为回环（`127.0.0.1` / `::1` / `localhost`）
    时保持 rmcp 默认 Host 校验；非回环（`0.0.0.0` / `::` / 具体内网 IP）时自动
    `disable_allowed_hosts()` 放开 Host 校验——只改 host 即达内网接入，配置面零新增。
- **鉴权要求**：`get_endpoint` / `list_endpoints` 的 `auth` 字段来源为 spec 的 `x-auth` 扩展
  （gateway gen-doc 按中间件白名单常量标注；public / jwt / admin / super_admin，用户已确认方案 A）。
  - gateway `build_openapi` 对每个 operation 追加 `x-auth`，非 public 端点同步补
    `security: [{bearer_jwt: []}]`，`components.securitySchemes` 幂等登记 `bearer_jwt`
    （type: http, scheme: bearer）——openapi.yaml 为自包含鉴权契约，Swagger UI / 既有消费者零影响（纯追加）。
  - 鉴权规则变更流程 = 修改中间件白名单常量（`jwt.rs::PUBLIC_PATHS` / `auth.rs::SUPER_ADMIN_PATHS` / `ADMIN_PATHS`）
    → 重新 gen-doc → 重启 doc-mcp-server，MCP 代码零改动。
  - MCP 侧兜底：`x-auth` 缺失且 `security` 非空 → 推导 `jwt`；完全无标注 → `auth` 为空并附
    note「spec 未标注鉴权，请确认已重新 gen-doc」（不臆造 public）——`list_endpoints` 在结果
    顶层附 note（存在无标注端点时），`get_endpoint` 在端点契约顶层附 note。
