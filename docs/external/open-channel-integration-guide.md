# FacAI 外部平台接入指南（开放通道）

> **适用范围**：外部系统以「租户级 key + 自己的用户标识」调用 FacAI 的会话与对话主链路。
> **本文档面向**：外部平台的**后端**开发者。
>
> 关联：内部前端请查阅 [frontend-integration-guide.md](./frontend-integration-guide.md)；
> 开放通道的行为契约见 `spec/api-contract.md` §5「开放通道」与 §11「外部平台接入头契约」。

---

## 〇、一句话概括

外部平台用一把**租户级 key**（不是 FacAI 账号）调用 `https://<open-host>/open/v1/...`，
并在每次请求里带上**自己系统的用户标识**；FacAI 会为该标识自动建一个**影子身份**，
使「会话归属、列表隔离、产物归属」与 FacAI 内部账号走**完全相同**的机制。

**三个关键前提**：

1. 开放通道**仅供外部平台的后端调用**，**严禁**浏览器 / 移动端**直连**（key 一旦进入前端即等于公开）。
2. 只能访问**自己标识名下**的会话——不同用户标识之间天然隔离，无需额外参数。
3. `conversation_id` 由 FacAI 签发，**外部平台必须自行持久化**。

---

## 一、接入前准备

向 FacAI 管理侧索取以下四项（前三项由管理侧在 **`/app-key`** 页面/接口签发）：

| 项 | 说明 |
|---|---|
| `key_id` | key 的公开标识 |
| `secret` | **仅在签发时显示一次**，此后不可找回、不可重置——请立即存入密钥管理系统 |
| `app_id` | 由 FacAI 生成的应用标识。它同时是**身份隔离维度**：不同 `app_id` 下同一个用户标识视为**两个不同的人** |
| 要调用的 `agent_id` | 开放通道**必填**（见 §五） |

管理侧同时会提供开放子集的 OpenAPI 文档（`fac gen-doc --profile open` 的产物）。
开放进程**不提供** Swagger UI，接口文档以该离线文件为准。

> ⚠️ 若管理侧告诉你「本次是轮换」——即用**同一个 `app_id`** 签发了新 key，那么旧 key 的
> 用户身份与会话在新 key 下**继续有效**（这正是轮换的价值）。反之，如果换了一个新 `app_id`，
> 则该应用下所有历史会话将不可见——**轮换务必复用 `app_id`**。

---

## 二、认证方式

### 三个请求头

每次请求携带：

| 头名 | 必填 | 值 | 说明 |
|---|---|---|---|
| `X-Tenant-Key` | **必填** | `<key_id>.<secret>` | 注意中间是一个英文句点，无空格 |
| `X-External-User-Id` | **必填** | 你方系统的用户唯一标识 | 见下方约束 |
| `X-External-User-Name` | 可选 | 用户展示名 | 仅用于 FacAI 侧的可读展示 |

```
POST /open/v1/conversation/create HTTP/1.1
Host: <open-host>
X-Tenant-Key: fk_1a2b3c4d5e6f7a8b.9f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a39281706f5e4d3c2b1a0
X-External-User-Id: user_10086
X-External-User-Name: 张三
Content-Type: application/json
```

### `X-External-User-Id` 的约束（重要）

FacAI **原样使用**该标识作为身份键，仅做以下合法性校验，**不做任何改写**（不折叠大小写、
不合并空白）——所以请保证你方对同一用户**始终传同一个值**：

- 长度 1–200 字符；
- **不得包含连续双下划线 `__`**（它是 FacAI 内部的标识分段符）；
- 仅限可见 ASCII 字符（不可含控制字符、不可含中文等非 ASCII 字符）。英文句点 `.` **是允许的**。

> 不满足上述任一条件 → **401**（且不会建号）。若你方现有标识含 `__` 或非 ASCII 字符，
> 请在接入前与 FacAI 侧确认映射方案，**不要自行改写**（自行改写可能造成同一用户建出两个身份）。

### 头名不可配置

上述三个头名**固定**，不可通过配置修改。改名属于破坏性接口变更。

### secret 泄露如何处置

FacAI **不提供**「重置 secret」。处置路径只有两条：

1. **轮换**：请管理侧用**同一个 `app_id`** 新签发一把 key → 你方切到新 key → 请管理侧**禁用**旧 key。
2. **禁用**：若已确认泄露，立即请管理侧禁用该 key——禁用**即时生效**（下一次请求即 401）。

> 旧的（已禁用的）key 记录会被保留用于审计，因此列表里可能长期看到 `disabled` 状态的条目。

---

## 三、完整调用序列

```
① POST /open/v1/conversation/create          创建会话（agent_id 必填）→ 拿到 conversation_id
② GET  /open/v1/chat/stream?conversation_id= 建立 SSE 订阅（先收到一条 subscription-ready）
③ POST /open/v1/chat                         发送本轮用户消息 → 收到 JSON 受理响应
④       （消费 ② 的 SSE 事件，直到 RUN_FINISHED / RUN_ERROR）
⑤ GET  /open/v1/media/{conversation_id}/{path}   取回产物文件（路径来自 ④ 的产物事件）
```

### ① 创建会话

```http
POST /open/v1/conversation/create
```

```json
{ "title": "订单咨询", "agent_id": "7493858466738606083", "model_id": "7493858466738606112" }
```

- `agent_id` **必填**——不存在 / 非本租户 / 已禁用 / 未绑定模型 → **422**。
- `model_id` 可选：省略则用该 agent 绑定的模型。
- 响应为对话对象，`conversation_id` 即 `id` 字段（**字符串**，见 §六）。
- **归属**：会话自动归属到本次请求的 `X-External-User-Id`，**请求体里没有也不接受 `user_id`**。

### ② 订阅事件流（SSE）

```http
GET /open/v1/chat/stream?conversation_id=7493858466738606083
```

- 订阅建立后**立即**收到一条就绪事件：

  ```
  data: {"type":"RAW","event":{"type":"subscription-ready","conversationId":"7493858466738606083"},"source":"gateway"}
  ```

- **建议先订阅、再发送**：这样 run 的首个事件不会漏收。
- 该端点**无副作用、幂等可重入**——断线 / 重连后重新订阅即可（重连窗口内的事件由 REST 补齐，
  见 §四）。
- 心跳：服务端每 15s 发送 SSE 注释行防代理超时（客户端应忽略注释行）。

### ③ 发送消息

```http
POST /open/v1/chat
```

```json
{ "threadId": "7493858466738606083", "messages": [ { "role": "user", "content": "帮我看看这个文件" } ] }
```

- `threadId` = `conversation_id`。
- `messages` 只需传**本轮**用户输入（历史由服务端从库加载）。
- 响应为**受理响应**（不是事件流）：

  ```json
  { "conversationId": "...", "jobId": "...", "status": "accepted", "jobType": "run" }
  ```

  `status` 恒为 `accepted`（已入队）；实际执行进度通过 ② 的 SSE 观察。
- 同一会话**并发发送会被拒**（**422**），请按会话串行发送。

### ④ 消费事件

SSE 事件为 AG-UI 风格 JSON。**正确性不依赖流**——终态与消息内容都能通过 REST 拉取兜底，
流只用于实时展示。主要事件类型：

| 事件 | 含义 |
|---|---|
| `RUN_STARTED` / `RUN_FINISHED` / `RUN_ERROR` | run 开始 / 结束 / 失败；收到后两者即代表本轮结束（服务端随后关流） |
| `TEXT_MESSAGE_START` / `CONTENT` / `END` | 助手文本消息的增量拼接（按 `messageId` 归并） |
| `TOOL_CALL_START` / `ARGS` / `END` / `RESULT` | 工具调用过程 |
| `RAW` | 通道内通知（如订阅就绪、产物事件） |

> **失败与挂起的区别**：`RUN_FINISHED` 的 `outcome` 可能表示「需要用户补充输入」
> （例如 agent 反问）。此时会话进入等待态，你方需以 `resume` 形式再次 `POST /open/v1/chat`
> 提交答复；直接按新消息发送会被拒（**422**）。

### ⑤ 取回产物

agent 生成的产物（文档 / 表格 / 图片等）通过 SSE 的产物事件或会话对象的 `artifacts` 字段
暴露 `path`，据此下载：

```http
GET /open/v1/media/7493858466738606083/report.md
```

- `path` 为会话工作区内的相对路径（可含子目录）。
- 只可下载**自己标识名下**会话的产物，否则 **404**。
- 出于安全，仅允许**展示类文件类型**（文档 / 表格 / 演示 / 图片 / PDF 等）；
  脚本类（`.js` / `.ts` / `.py` 等）一律 **404**。

### 补充：如何上传文件给 agent 分析

```http
POST /open/v1/upload/{conversation_id}      # multipart/form-data，字段名 file
```

- 响应给出 `path`；随后在 `POST /open/v1/chat` 的消息 content 中以 file 块引用：

  ```json
  { "messages": [ { "role": "user", "content": [
      { "type": "text", "text": "帮我分析这份数据" },
      { "type": "file", "path": "uploads/data.xlsx" } ] } ] }
  ```

- 单文件上限 10MB；上传目录不参与产物登记（它不会被当成 agent 产物返回给你）。

---

## 四、会话标识与会话列表

- `conversation_id` 由 FacAI 签发，**外部平台必须自行持久化**（FacAI 不做「按你方标识反查
  会话」的接口约定）。建议在你方业务表里建立 `(外部用户标识) → conversation_id` 的映射。
- **丢失兜底路径**：`GET /open/v1/conversation/list`（分页）只返回**当前
  `X-External-User-Id` 名下**的会话；按时间倒序识别最近会话即可恢复。
- 会话可长期复用：同一个 `conversation_id` 可持续追加多轮对话。

```http
GET /open/v1/conversation/list?page=1&per_page=20
GET /open/v1/conversation/7493858466738606083
```

---

## 五、边界与限制

| 项 | 说明 |
|---|---|
| **只能看到自己名下** | 列表 / 详情 / 产物一律限定为当前 `X-External-User-Id` 的会话；他人的会话返回 **404**（不区分「不存在」与「无权」，以防探测） |
| **不可修改 / 删除会话** | `PUT` / `DELETE /open/v1/conversation/{id}` **未开放**（返回 **405**，不是 404——该路径存在，只是只开放了 `GET`）；会话内修改请通过对话进行 |
| **不可枚举 agent** | 开放通道不提供 agent 列表接口；`agent_id` 由管理侧提供 |
| **`agent_id` 必填** | 创建会话时必须显式指定（不存在 / 跨租户 / 已禁用 / 未绑定模型 → 422） |
| **无接口文档页** | 开放进程不提供 Swagger；接口文档以管理侧提供的离线 OpenAPI 文件为准 |
| **无 IP 白名单 / 无请求签名** | 本期未提供；安全性依赖「key 保密 + 仅后端调用」 |
| **限流 / 计量 / 配额** | 本期未提供，管理侧如需可另议 |

---

## 六、错误码与数据类型

| 状态码 | 含义 | 你方处理 |
|---|---|---|
| `200` | 成功 | — |
| `401` | **认证失败**——key 缺失 / 结构与格式非法 / 未签发 / 已禁用 / 已过期 / secret 不匹配 / 用户标识非法。**所有原因共用 401 且响应体为空**，不区分 | 检查 `X-Tenant-Key` 与 `X-External-User-Id`；不要重试同一请求 |
| `404` | 资源不存在**或**对你不可见（两者同码，不泄露存在性） | 不要重试；按「不存在」处理 |
| `405` | 请求方法未开放（如对会话调 `PUT` / `DELETE`）——该路径存在，但只提供文档列出的方法 | 不要重试；改用已开放的方法，或通过对话修改 |
| `422` | 参数问题（如缺少 `agent_id`、并发发送、会话状态不允许当前操作） | **可**根据响应文本修正后重试 |
| `500` | 服务端内部故障（**不是**认证失败） | 可退避重试；持续失败请联系 FacAI 侧 |

**数据类型约定**：

- 所有 **ID 类字段**（`conversation_id` / `agent_id` / `model_id` / `jobId` 等）序列化为
  **字符串**，请按字符串处理（不要转成数字——19 位整数会超出部分语言的精度）。
- **时间戳**（`created_at` / `updated_at` / `expires_at`）为**毫秒级整数**，保持数字类型。
- **小整数**（`turn` / `token_count` 等）为数字。
- 成功响应统一 `Content-Type: application/json`；`/chat/stream` 为 `text/event-stream`。

---

## 七、架构提示

```
你方后端 ──HTTPS──▶ 反代（TLS 终结） ──▶ FacAI 开放进程 ──▶ 与你方用户一一对应的影子身份
```

- **必须由你方后端调用**：开放通道面向服务端集成。若由浏览器或移动端直连，
  key 与 secret 等同于对终端用户公开——这会使你方全部会话数据暴露给任何拿到 key 的人。
- **建议为每个终端用户使用独立且稳定的 `X-External-User-Id`**：隔离由该标识保证；
  若你方对所有用户使用同一个标识（例如固定为 `default`），则你方**所有用户共享同一批会话**。
- **TLS 由前置反向代理终结**，请始终使用 `https://`。
- **建议在服务端实现**：key 的安全存储与轮换、`(用户标识, conversation_id)` 映射持久化、
  SSE 断线重连与 REST 补齐。
