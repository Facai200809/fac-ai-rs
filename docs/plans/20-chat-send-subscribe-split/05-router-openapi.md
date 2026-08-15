# 步骤 05：路由注册与 OpenAPI 同步

> 文件：`src/gateway/router.rs`
> 依赖：[步骤 03](./03-post-chat-trigger.md)（`chat_run` 新签名）、[步骤 04](./04-get-chat-stream.md)（`chat_stream` handler）

---

## 目标

注册 `GET /chat/stream` 路由，并同步 `ChatOpenApi` 文档存根：POST /chat 响应形态从 SSE 改为 JSON 受理响应、新增 /chat/stream 的 OpenAPI 条目（query 参数 + SSE 响应），保证 Swagger UI 与离线 `gen-doc` 输出一致（api-contract §8 契约）。

---

## 模块结构

```
src/gateway/
└── router.rs    ← 路由注册 + chat_openapi 存根更新（无新增文件）
```

---

## 核心定义

### 1. 路由注册（`build_router` 内）

```rust
// chat 端点（SSE 流式响应 / JSON 受理响应，不经过 Namespace/Endpoint 框架）
// POST /chat：AG-UI 协议入口——写 PG 队列 + 返回 JSON 受理响应（纯触发，ADR-026）
// GET /chat/stream：会话事件流订阅（SSE，conversation_id 必填，ADR-026）
// GET /chat/health：chat 端点可用性探测
router = router
    .route("/chat", axum::routing::post(chat::chat_run))
    .route("/chat/stream", axum::routing::get(chat::chat_stream))
    .route("/chat/health", axum::routing::get(chat::chat_health));
```

### 2. OpenAPI 存根更新（`chat_run_doc` 改写 + 新增 `chat_stream_doc`）

```rust
// chat::chat_run 的 OpenAPI 文档存根（不参与实际路由，仅用于 spec 生成）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    post,
    path = "/chat",
    tag = "chat",
    operation_id = "chat_run",
    description = "启动 agent run（AG-UI 协议入口，纯触发，ADR-026）。将任务写入 PG 队列，返回 JSON 受理响应（含 conversation_id / job_id）。事件订阅走 GET /chat/stream。",
    request_body = RunAgentInput,
    responses(
        (status = 200, description = "受理成功（job 入队确认）",
         body = ChatAcceptResponse, content_type = "application/json"),
        (status = 422, description = "参数错误：threadId 非数字 / conversation 正在运行中 / 有待回答的问题"),
        (status = 401, description = "未登录或无权操作此 conversation"),
        (status = 404, description = "conversation 不存在"),
    ),
    security(("bearer_jwt" = []))
)]
fn chat_run_doc() {}

// chat::chat_stream 的 OpenAPI 文档存根（不参与实际路由，仅用于 spec 生成）
#[allow(dead_code)] // 仅由 utoipa 宏在编译期消费
#[utoipa::path(
    get,
    path = "/chat/stream",
    tag = "chat",
    operation_id = "chat_stream",
    description = "订阅会话事件流（SSE，ADR-026）。conversation_id 必填；建立订阅后先推送订阅就绪 RAW 事件，随后原样透传 AG-UI 事件；收到 RUN_FINISHED / RUN_ERROR 后关闭。断线后可任意重订阅（窗口内事件不补发）。",
    params(ChatStreamQuery),
    responses(
        (status = 200, description = "SSE 流（首条为订阅就绪 RAW 事件，随后为 AG-UI 协议事件，content-type: text/event-stream）",
         content_type = "text/event-stream"),
        (status = 400, description = "conversation_id 缺失（axum Query 提取器拒绝，handler 未执行）"),
        (status = 422, description = "conversation_id 非数字"),
        (status = 401, description = "未登录或无权操作此 conversation"),
        (status = 404, description = "conversation 不存在"),
    ),
    security(("bearer_jwt" = []))
)]
fn chat_stream_doc() {}

// chat::chat_health 的 OpenAPI 文档存根——保留，零改动

/// /chat 端点独立 OpenAPI spec——聚合上述文档存根。
#[derive(OpenApiDerive)]
#[openapi(
    paths(chat_run_doc, chat_stream_doc, chat_health_doc),
    components(schemas(RunAgentInput, ChatAcceptResponse, ChatStreamQuery)),
    tags((name = "chat", description = "AG-UI 协议入口（发送触发 + 事件订阅）"))
)]
struct ChatOpenApi;
```

---

## 调用关系

```
router.rs（build_router）
   ├─ POST /chat         ──► chat::chat_run（步骤 03）
   ├─ GET  /chat/stream  ──► chat::chat_stream（步骤 04）
   └─ GET  /chat/health  ──► chat::chat_health（保留）
router.rs（build_openapi / ChatOpenApi）
   ├─ chat_run_doc / chat_stream_doc / chat_health_doc ──► Swagger UI + gen-doc 离线输出
   └─ components: RunAgentInput / ChatAcceptResponse / ChatStreamQuery
```

---

## 设计要点

1. **路由无冲突**：axum 0.8 中 `/chat`（POST）、`/chat/stream`（GET）、`/chat/health`（GET）路径段互不重叠，直接并列注册即可；`/chat/stream` 不经过 Namespace 框架（SSE 响应），与 `/chat` 同属手动注册区。

2. **OpenAPI 存根必须同步**：api-contract §8 契约——`/chat` 条目在 `build_openapi()` 中经独立 `ChatOpenApi` 存根手动合并，保证 Swagger UI 与离线 `gen-doc` 一致。POST 响应形态改变（SSE → JSON）若不同步，前端按文档对接会拿到错误预期（文档声称 SSE 实际返回 JSON），属破坏性契约漂移。

3. **`ChatStreamQuery` 经 `params(...)` 声明**：utoipa 会为 `conversation_id` 生成 query 参数文档（String 类型），与 handler 的 `Query<ChatStreamQuery>` 提取一一对应；响应仍标注 `text/event-stream`（SSE 无法用 JSON schema 描述，沿用现有存根手法，详细事件类型见 agent-contract.md）。

4. **description 语义对齐 ADR-026**：`chat_run` 描述明确「纯触发 + 受理响应 + 订阅走 /chat/stream」；`chat_stream` 描述明确「conversation_id 必填 + 订阅就绪 RAW 事件 + 终态关流 + 断线可重订阅不补发」，避免文档与实现语义再次脱节（ADR-026 决策 2 的接口形态一次性写对）。

5. **组件表补全**：`components(schemas(...))` 增加 `ChatAcceptResponse` / `ChatStreamQuery`（二者均已 derive `ToSchema`，步骤 01），Swagger UI 可直接查看请求/响应示例。
