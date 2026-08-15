# 步骤 04：GET /chat/stream 订阅端点

> 文件：`src/gateway/handler/business/chat.rs`
> 依赖：[步骤 01](./01-basic-types.md)（`ChatStreamQuery`）、[步骤 02](./02-sse-bridge.md)（bridge 就绪注入）、[步骤 03](./03-post-chat-trigger.md)（归属校验 helper）

---

## 目标

新增 `chat_stream` handler：GET `/chat/stream?conversation_id=xxx`，JWT 鉴权 + conversation 归属校验（与 POST 同一套 helper），桥接 Redis `agent:stream:{conversation_id}` 返回 SSE 流（订阅建立即推 RAW 就绪事件，由步骤 02 的 bridge 完成）。端点无副作用、幂等可重入。

---

## 模块结构

```
src/gateway/handler/business/
└── chat.rs    ← 新增 chat_stream handler（与 chat_run / chat_health 同文件，无新增文件）
```

---

## 核心定义

```rust
/// GET /chat/stream — 订阅会话事件流（SSE，ADR-026）
///
/// JWT 鉴权 + conversation 归属校验（同 POST，`validate_conversation_ownership` 共用）。
/// 桥接 Redis `agent:stream:{conversation_id}`，订阅建立后先推送 RAW 就绪确认事件，
/// 随后原样透传 AG-UI 事件；收到 RUN_FINISHED / RUN_ERROR 后关闭。
///
/// 端点**无副作用、幂等可重入**：断线后可任意重订阅（断连窗口内已发生的事件
/// 不补发，正确性由 DB + REST 拉取兜底，ADR-026）；不创建会话
/// （conversation_id 必填，新会话由前端显式调用既有 POST /conversation/create）。
///
/// 流式连接建立 / 重连 / 展示与订阅-发送时序由前端处理，后端只保证
/// 接口形态与事件透传正确性（ADR-026 产品定位）。
pub async fn chat_stream(
    State(state): State<AppState>,
    auth: axum::Extension<AuthUser>,
    Query(query): Query<ChatStreamQuery>,
) -> Result<Response, ApiError> {
    // 1. conversation_id 解析（query.conversation_id parse i64，失败 → Validation）
    let conversation_id: i64 = query
        .conversation_id
        .parse()
        .map_err(|_| ApiError::Validation("conversation_id 必须为数字".into()))?;

    // 2. 校验 conversation 归属（复用步骤 03 抽取的 helper，与 POST /chat 同语义）
    validate_conversation_ownership(&state.db, &auth, conversation_id).await?;

    // 3. 桥接 Redis（订阅就绪事件注入 + 终态关流由 bridge 内部完成，步骤 02）
    let sse = create_agui_sse_stream(state.redis_url.clone(), conversation_id);
    Ok(sse.into_response())
}
```

---

## 调用关系

```
GET /chat/stream?conversation_id=xxx
   │ Query(ChatStreamQuery) + Extension(AuthUser)
   ▼
chat_stream
   ├─ parse conversation_id（String → i64）
   ├─ validate_conversation_ownership(db, auth, conversation_id)  ← 与 POST 共用（步骤 03）
   └─ create_agui_sse_stream(redis_url, conversation_id)          ← 步骤 02 bridge
        ├─ 订阅 agent:stream:{conversation_id}
        ├─ 注入 RAW 就绪事件 ──► 首条 SSE data
        ├─ 透传 AG-UI 事件      ──► SSE data 行（keep-alive 长挂）
        └─ RUN_FINISHED / RUN_ERROR ──► 关闭流
```

---

## 设计要点

1. **不做状态校验（与 POST 的唯一鉴权差异）**：订阅与 run 生命周期**解耦**——订阅时 run 可能未开始、进行中、已结束、挂起等待，均合法。订阅端点只保证「归属正确 + 事件可透传」，状态机语义由 POST 与 worker 承担；这正是「订阅可任意重入」的前提（ADR-026 决策 3）。

2. **conversation_id 必填且无隐式建会话**：query 参数**缺失** → 400（axum 原生 `Query<T>` 提取器拒绝，handler 未执行——本 handler 不经过 Endpoint 框架，无 422 映射；与既有 `chat_run` 的 malformed body → 400 同款行为）；**非数字** → 422 `Validation`（handler 内 parse 失败）。**不**支持空参隐式创建 conversation（ADR-026 决策 3 修订定稿：订阅端点保持无副作用，建会话是独立生命周期动作，回归既有 `POST /conversation/create`）。隐式建会话会使同一 GET 因参数差异产生副作用，与「断线重订阅幂等」语义冲突（ADR-026 理由 3）。

3. **幂等可重入 = 零写路径**：handler 只读 DB（归属校验）+ 订阅 Redis + 透传，不写任何表；断线 / 刷新 / 切窗后前端可随时重新 GET，收订阅之后的**后续**事件（ADR-025 断连可见性缺口由本端点缓解）。

4. **归属校验复用而非复制**：`validate_conversation_ownership` 是步骤 03 从 `chat_run` 抽取的同一函数——POST 与 GET 的鉴权行为永远一致，杜绝两处各自演化的风险（复用决策树：当前模块内已有实现 → 抽取复用，不重复建设）。

5. **handler 保持薄**：鉴权与解析之外的全部流式逻辑（就绪注入、终态检测、keep-alive、断连清理）都收敛在 `create_agui_sse_stream`（步骤 02），handler 只做「参数 → 鉴权 → 桥接」三件事，职责单一、可读性高。

6. **边界情况**：查询参数解析失败（缺失 → 400、非数字 → 422）与归属校验失败（401 / 404）均在**建立 SSE 连接之前**返回 HTTP 错误，不会出现「已建流再抛错」的中间态；Redis 连接失败则经 bridge 发真实 `RUN_ERROR` 后关流（步骤 02 设计要点 5），前端可感知订阅通道自身故障。
