# 步骤 07：契约同步 + 前端对接文档 + 端到端验收

> 文件：`spec/api-contract.md`、`docs/external/frontend-integration-guide.md`
> 依赖：[步骤 01](./01-basic-types.md) 至 [步骤 06](./06-tests.md)（全部实现与测试就绪）

---

## 目标

同步行为契约与前端对接文档（ADR-026 负面后果的缓解项：`/chat` 端点表、流程描述、字段映射章节整体改写；前端对接文档重写），并给出端到端验收流程，确认「发送与订阅拆分」整体跑通。

---

## 模块结构

```
spec/
└── api-contract.md   ← §5 智能体对话章节整体改写；§6 雪花 ID 例外说明更新；§8 OpenAPI 说明更新

docs/external/
└── frontend-integration-guide.md ← 重写（接口形态 + 时序链 + 断连重订阅 + @ag-ui/client 适配结论）
```

---

## 核心定义（契约改写要点）

### 1. spec/api-contract.md §5「智能体对话（/chat）」整体改写

**端点表**改为：

| 方法 | 路径 | 认证 | Content-Type | 响应 |
|------|------|------|-------------|------|
| POST | `/chat` | 需要 | application/json | `200 application/json`（ChatAcceptResponse 受理响应） |
| GET | `/chat/stream` | 需要 | — | `text/event-stream` (SSE) |
| GET | `/chat/health` | 需要 | — | `200 {"status":"ok"}` |

**POST /chat 流程描述**改写为：

```
1. Gateway 鉴权后校验 conversation 归属（tenant + user）与状态：
   - running：拦截（防并发，422）
   - waiting + 非 resume 请求：拦截（422，提示"待回答问题需先回答"）；waiting + resume 请求放行走恢复流程
2. 任务写入 agent_run_jobs PG 队列表（status = pending）
3. 返回 JSON 受理响应 ChatAcceptResponse（不再返回 SSE 流；事件订阅走 GET /chat/stream）
```

**GET /chat/stream 流程描述**新增：

```
1. conversation_id 必填（query 参数），缺失 → 400（axum Query 提取器拒绝）、非数字 → 422（handler 内 Validation）；不支持下空参隐式建会话
2. 鉴权 + conversation 归属校验（tenant + user + 软删，同 POST）
3. 订阅 Redis agent:stream:{conversation_id}，订阅建立后先推送一条订阅就绪 RAW 事件
   （{ "type": "RAW", "event": { "type": "subscription-ready", "conversationId": "..." }, "source": "gateway" }）
4. 随后原样透传 AG-UI 事件为 SSE data 行；收到 RUN_FINISHED / RUN_ERROR 后关闭
5. 断线后可任意重订阅（订阅端点无副作用、幂等可重入）；断连窗口内已发生的事件不补发
```

**SSE 保护小节**更新：

```
- keep_alive：15s 间隔发送 SSE comment 防代理超时
- 无 idle 超时假 RUN_ERROR：订阅与发送解耦后，"无事件"是订阅通道合法常态
  （worker 感知职责由 POST 受理响应 + 前端发送侧超时承担）
- 连接 / 订阅失败发送真实 RUN_ERROR 后关闭
- 客户端断开 → 后台 redis 订阅自动取消
```

**字段映射**（threadId → conversation_id、resume → job_type 等）**保持不变**，仅补充「POST 响应含 conversationId / jobId（string，ADR-015）」。

### 2. spec/api-contract.md §6「雪花 ID 序列化保证」例外说明更新

- 原「SSE 流（/chat）例外」改写为「SSE 流（GET /chat/stream）例外」：gateway 桥接原样转发 redis 上的 AG-UI wire 事件，其 ID 类字段天然为 String，无需额外处理。
- 补充：POST /chat 受理响应 `ChatAcceptResponse` 的 `conversationId` / `jobId` 为雪花 ID，**MUST** 序列化为 string（非例外）。

### 3. spec/api-contract.md §8「OpenAPI 文档」说明更新

- 「`/chat` 与 `/chat/health` 绕过 Namespace 框架（SSE 流式响应）」改为「`/chat`、`/chat/stream`、`/chat/health` 绕过 Namespace 框架（JSON 受理响应 / SSE 流式响应）」，文档存根独立维护于 `router.rs`。

### 4. docs/external/frontend-integration-guide.md 重写

覆盖以下变更（对齐 ADR-026 决策 4/6 与用户确认的产品定位）：

- **新接口形态**：POST /chat 返回 JSON 受理响应（不再返回 SSE）；新增 GET /chat/stream 订阅端点。
- **新聊天发送时序链**：`POST /conversation/create` 拿 conversation_id（响应 DTO `Conversation` 为 snake_case，conversation_id 即 `id` 字段，ADR-015 string 序列化）→ GET /chat/stream 订阅（收到 RAW `subscription-ready` 就绪事件）→ POST /chat 发送 → 事件不漏收。
- **切窗 / 断连重订阅**：切换历史会话窗口或断连后，重新 GET /chat/stream 即可收**后续**事件；窗口内已发生事件不补发（以 `GET /message/list` REST 拉取兜底）。
- **SSE 生命周期**：收到 RUN_FINISHED / RUN_ERROR 后流关闭；无 run 期间 keep-alive 长挂；**无 idle 假 RUN_ERROR**——发送侧超时由前端基于 POST 受理响应自行控制。
- **@ag-ui/client 适配结论**：官方 client 绑定「POST 返回事件流」假设，与新接口形态不符——能适配则适配，不能适配则弃用、前端自封装订阅层（EventSource 原生支持，就绪事件 + run 级关流语义清晰）。

---

## 调用关系（验收流程）

```
cargo test --lib                                  ① 单元测试全绿
cargo test --lib -- integration::chat_sse_smoke --ignored   ② 真库冒烟（活体 PG + Redis）
cargo run -- gen-doc -o /tmp/openapi.yaml         ③ 离线 OpenAPI 生成（/chat 与 /chat/stream 条目核对）
手工 curl 时序验收                                  ④ 见下
```

**④ 手工时序验收（活体环境）**：

```bash
# 1. 登录拿 token
TOKEN=$(curl -s -X POST http://localhost:8080/auth/login -H 'Content-Type: application/json' \
  -d '{"username":"admin","password":"..."}' | jq -r .token)

# 2. 建会话（POST /conversation/create，JWT 填充归属）
#    注意：CreateConversationRequest 的 model 为必填字段（非 Option）；响应 DTO Conversation
#    无 camelCase rename（shared/schema/chat.rs），conversation_id 对应字段为 snake_case 的 `id`
#    （ADR-015 序列化为 string）。
CID=$(curl -s -X POST http://localhost:8080/conversation/create -H "Authorization: Bearer $TOKEN" \
  -H 'Content-Type: application/json' -d '{"title":"时序验收","model":"deepseek"}' | jq -r .id)

# 3. 先订阅（后台挂起）：首条 data 应为 RAW 订阅就绪事件
curl -N -H "Authorization: Bearer $TOKEN" "http://localhost:8080/chat/stream?conversation_id=$CID" &

# 4. 再发送（收到就绪后）：POST /chat 返回 JSON 受理响应（conversationId / jobId 为 string）
curl -s -X POST http://localhost:8080/chat -H "Authorization: Bearer $TOKEN" \
  -H 'Content-Type: application/json' \
  -d "{\"threadId\":\"$CID\",\"messages\":[{\"role\":\"user\",\"content\":\"你好\"}]}"
# 期望：{"conversationId":"...","jobId":"...","status":"accepted","jobType":"run"}

# 5. 订阅流依次收到 RUN_STARTED → ... → RUN_FINISHED 后关闭
```

**验收判定**：① ② 通过；③ 的 openapi.yaml 含 `/chat`（响应 ChatAcceptResponse）与 `/chat/stream`（query 参数 conversation_id、SSE 响应）两条目；④ 的 POST 返回 JSON 受理、订阅首事件为 RAW 就绪、run 事件完整透传、终态后关流。全部通过后更新 `todos/README.md` 勾选 ADR-026 条目，经 `/facai-contract` 复核契约后提交。

---

## 设计要点

1. **契约改写范围 = ADR-026 负面后果的缓解项**：ADR 明确「`/chat` 端点表、流程描述、字段映射章节整体改写」——本步骤把 api-contract 的 §5 相关小节整体重写，避免逐句修补留下前后矛盾；§6/§8 的例外说明同步更新，保证全文档自洽。

2. **前端对接文档是破坏性变更的前置条件**：POST 响应形态改变（SSE → JSON）要求前后端协同发版；`frontend-integration-guide.md` 重写为前端提供唯一正确依据（新时序链 + RAW 就绪事件 + 断连重订阅），防止前端按旧文档对接造成联调返工（ADR-026 负面后果缓解）。

3. **契约更新方法论**：spec 更新遵循 /facai-contract 流程——本计划决策依据充分（ADR-026 Accepted + 用户拍板），属于「有明确依据 → 直接更新」分支；更新后经 selfcheck 验证契约与代码一致（selfcheck 对新增端点/响应形态做确定性检查）。

4. **验收覆盖三层**：编译与单测（①）、真库冒烟（②）、接口形态文档与端到端时序（③④）——分别对应「代码正确」、「链路正确」、「接口契约正确」，与 ADR-026 的交付边界（接口形态 + 事件透传正确性）一一对应。

5. **不做（明确排除）**：不实现断连窗口事件补发（无回放，ADR-026 决策）；不实现前端订阅层（前端职责）；不新增任何 DB 表 / 迁移 / 配置项；不触碰 worker / redis 通道 / agent 层。

6. **与 ADR-025 /chat/stop 的衔接（提示，非本计划范围）**：todos/README.md 将 ADR-025/026/027 列为「建议合并实施」，但用户本次需求仅覆盖 ADR-026 拆分；`/chat/stop` 端点当前未实现（src/ 无对应路由）。本计划 §5 端点表只写既有 + 本计划端点，**不**预写 `/chat/stop` 条目（避免契约声明未实现端点）；ADR-025 落地时 §5 端点表需再次更新，属既有迭代流程，本计划仅在此留痕提示。
