# 步骤 3：POST /chat/stop 端点

> 文件：`src/gateway/handler/business/chat.rs`（新增 chat_stop）、`src/gateway/router.rs`（路由 + OpenAPI 存根）、`src/shared/schema/chat.rs`（复用步骤 1 DTO）
> 依赖：[步骤 1](./01-shared-cancel-primitives.md)（set_cancel_flag / ChatStopInput / ChatStopResponse）、[步骤 2](./02-gateway-chat-admission.md)（has_unclosed_job / AppState.redis_pool）

---

## 目标

实现 ADR-025 决策 4 的停止端点：幂等三分支——存在未收口 job（pending / claimed，含 run 执行中）→ 写入取消标志返回「已受理」；`waiting` → 返回成功 + 提示走 resume 决策取消挂起（已知限制，不写标志）；已结束 → 返回成功无副作用且不写标志（防残留标志误伤后续 run）。归属校验同 `/chat`。

---

## 模块结构

```
src/gateway/
├── handler/business/chat.rs   ← 新增：chat_stop handler
├── router.rs                  ← 扩展：/chat/stop 路由 + chat_stop_doc OpenAPI 存根 + ChatOpenApi 聚合
└── error.rs                   ← 复用（零改动）
```

---

## 核心定义

```rust
// src/gateway/handler/business/chat.rs（新增 handler）

/// POST /chat/stop — 协作式停止 run（ADR-025 决策 4）
///
/// 幂等语义三分支：
/// - 存在未收口 job（pending / claimed，含 run 执行中）→ 写入取消标志 agent:cancel:{id}，
///   返回 accepted（覆盖「job 已入队、run 尚未开始」窗口，run 入口原子 DEL 判定即停）
/// - conversation.status == "waiting" → 返回 waiting_hint，**不写标志**（已知限制：
///   waiting 无未收口 run 可停；取消挂起须走 resume 决策，真正停止需 resume 后 run 运行中再次 stop）
/// - 已结束（completed / stopped / failed / budget_exhausted，且无未收口 job）→ 返回 noop，不写标志
///
/// 归属校验同 POST /chat：tenant_id + user_id + deleted_at。
pub async fn chat_stop(
    State(state): State<AppState>,
    auth: axum::Extension<AuthUser>,
    Json(input): Json<ChatStopInput>,
) -> Result<Json<ChatStopResponse>, ApiError> {
    // 1. threadId 解析 → conversation_id（同 chat_run）
    // 2. 归属校验（同 chat_run）：conversation 存在（404）+ tenant（404）+ user（401）+ deleted_at
    // 3. 分支判定：
    //    if has_unclosed_job(&state.db, conversation_id).await? {
    //        // 写标志（Redis 故障 → 500，用户可重试；ADR-025 负面后果）
    //        set_cancel_flag(&state.redis_pool, conversation_id).await?;
    //        Ok(Json(ChatStopResponse { status: "accepted", message: "已受理停止请求，run 将在下一安全点停止".into() }))
    //    } else if conv.status == "waiting" {
    //        Ok(Json(ChatStopResponse { status: "waiting_hint", message: "会话挂起中（等待决策）。停止挂起请先 resume 提交决策，run 运行中可再次停止".into() }))
    //    } else {
    //        // completed / stopped / failed / budget_exhausted / active 且无未收口 job —— 无 run 可停
    //        Ok(Json(ChatStopResponse { status: "noop", message: "当前无运行中的 run，无需停止".into() }))
    //    }
    ...
}
```

```rust
// src/gateway/router.rs（扩展）

// build_router 内追加：
router = router
    .route("/chat", axum::routing::post(chat::chat_run))
    .route("/chat/stop", axum::routing::post(chat::chat_stop))
    .route("/chat/health", axum::routing::get(chat::chat_health));

// chat_stop_doc 存根（对齐 chat_run_doc 模式）：
#[allow(dead_code)]
#[utoipa::path(
    post,
    path = "/chat/stop",
    tag = "chat",
    operation_id = "chat_stop",
    description = "协作式停止 run（ADR-025）。幂等：存在未收口 job 写入取消标志返回 accepted；waiting 返回提示走 resume；已结束无副作用。",
    request_body = ChatStopInput,
    responses(
        (status = 200, description = "JSON 受理响应（status: accepted / waiting_hint / noop）",
         content_type = "application/json"),
        (status = 401, description = "未登录或无权操作此 conversation"),
        (status = 404, description = "conversation 不存在"),
        (status = 500, description = "Redis 故障——取消标志写入失败，可重试"),
    ),
    security(("bearer_jwt" = []))
)]
fn chat_stop_doc() {}

// ChatOpenApi 聚合追加：paths(..., chat_stop_doc)、components(schemas(..., ChatStopInput, ChatStopResponse))
```

---

## 调用关系

```
POST /chat/stop（前端，携带 threadId）
   │
   ▼
chat_stop handler
   ├─► conversation 归属校验（同 /chat：tenant + user + deleted_at）
   ├─► has_unclosed_job（步骤 2 同一查询点）
   │     ├─ true ──► set_cancel_flag（SET agent:cancel:{id} EX 1800）──► 200 {status:"accepted"}
   │     │              （Redis 故障 → 500）
   │     └─ false ──► conv.status 分支
   │                    ├─ "waiting" ────► 200 {status:"waiting_hint"}（不写标志）
   │                    └─ 其他 ─────────► 200 {status:"noop"}（不写标志）
   ▼
worker 侧：入口 GETDEL 消费标志 → 协作式收口（步骤 4/5/6）
```

---

## 设计要点

1. **三分支的顺序即决策 4 语义**：先判「存在未收口 job」再判状态——`waiting` 时 run 已收口（job 终态）必无未收口 job，天然落入 waiting 分支；已结束同理落入 noop 分支；而「pending job + active 状态」（status 尚未 running）由第一分支捕获（这正是决策 4/9 要覆盖的窗口）。分支条件互斥，顺序无关正确性，但「未收口 job 优先」保证判定与 `/chat` 准入共用同一事实源。
2. **`waiting` 分支不写标志**（已知限制如实保留）：waiting 无未收口 run 可停；若写标志，会被 resume 后 run 的入口 GETDEL 消费而**误停 resume 的 run**（备选方案 F 被否的原因），且挂起工具关闭本就须走 resume 决策（checkpoint 唯一写入口）。响应提示文案如实描述两步语义，不伪装成「已停止」（契约层面同口径，见步骤 8）。
3. **已结束不写标志**：避免残留标志误伤后续 run——若 completed 后仍写标志，下次 POST /chat 虽会入队清除，但「stop 已受理却无对象」是错误信号；返回 noop 明确「无 run 可停」，前端据此隐藏停止按钮。
4. **`active` 且无未收口 job → noop**：决策 4 只列 waiting / 已结束两类，但 active + 无 job（正常空闲会话）同样无 run 可停——归入 noop 分支（默认兜底），语义一致（返回成功无副作用）。该分支不因「status 未知值」报错——保持幂等端点的宽容性。
5. **幂等性来源**：`set_cancel_flag` 为幂等 SET（覆盖同值）；重复 stop、stop 与自然完成竞态、stop 与崩溃竞态均有确定性语义（标志由入口消费 / 收口删除 / TTL 三重处置，决策 6）。端点本身无状态，天然幂等可重放。
6. **归属校验与 `/chat` 完全一致**（决策 4）：tenant_id 过滤（404 防跨租户探测）+ user_id 匹配（401）+ deleted_at 过滤——不因端点不同而放宽，防越权停止他人 run。
7. **OpenAPI 挂接模式复用**：`/chat/stop` 走既有「非 Namespace 直挂 + `ChatOpenApi` 手动合并存根」模式（与 `/chat` / `/chat/health` 同构，router.rs 注释明示），Swagger 与 `gen-doc` 输出同步覆盖。
