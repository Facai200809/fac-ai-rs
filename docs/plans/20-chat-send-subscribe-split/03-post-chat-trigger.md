# 步骤 03：POST /chat 纯触发改造（JSON 受理响应）

> 文件：`src/gateway/handler/business/chat.rs`
> 依赖：[步骤 01](./01-basic-types.md)（`ChatAcceptResponse`）

---

## 目标

将 `chat_run` 从「入队 + 返回 SSE 流」改为**纯触发**：入队逻辑与状态校验**完全不变**，仅把返回侧从 SSE 流替换为 JSON 受理响应（含 conversation_id / job_id）；同时把 conversation 归属校验从内联逻辑抽取为模块内 helper，供步骤 04 的 GET 订阅端点复用。

---

## 模块结构

```
src/gateway/handler/business/
└── chat.rs    ← chat_run 改纯触发；新增 validate_conversation_ownership（无新增文件）
```

---

## 核心定义

```rust
//! Chat handler——AG-UI 协议入口（POST /chat 纯触发 + GET /chat/stream 订阅，ADR-026）。
//!
//! 不使用声明式 Endpoint 框架（POST 返回 JSON 受理响应、GET 返回 SSE 流），直接注册为 axum handler。
//!
//! 流程：
//! - POST /chat：鉴权 → 校验 conversation 归属 → 状态校验 → 写入 agent_run_jobs PG 队列 → 返回 JSON 受理响应
//! - GET /chat/stream：鉴权 → 校验 conversation 归属 → 桥接 Redis pub/sub（订阅就绪 + 透传 AG-UI 事件）

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;

// 保留：use crate::gateway::service::sse::create_agui_sse_stream;
//       （chat_run 不再调用，但步骤 04 的 chat_stream 同文件仍使用，import 保留）

/// POST /chat — 启动 agent run（AG-UI 协议入口，纯触发，ADR-026）
///
/// 接收 AG-UI RunAgentInput，校验后写入 PG 队列，返回 JSON 受理响应
/// （不再返回 SSE 流——事件订阅走 GET /chat/stream）。
/// Worker 进程消费队列执行 LoopEngine 并通过 Redis pub/sub 发布 AG-UI 事件。
pub async fn chat_run(
    State(state): State<AppState>,
    auth: axum::Extension<AuthUser>,
    Json(input): Json<RunAgentInput>,
) -> Result<Json<ChatAcceptResponse>, ApiError> {
    // 1. 解析 threadId → conversation_id（parse 失败 → Validation，逻辑不变）
    let conversation_id: i64 = input.thread_id.parse()
        .map_err(|_| ApiError::Validation("threadId 必须为数字（conversation_id）".into()))?;

    // 2. 校验 conversation 归属（tenant_id + user_id + 软删）——抽取为 helper
    let _conv = validate_conversation_ownership(&state.db, &auth, conversation_id).await?;

    // 3. 判定 job_type：resume 存在 → "resume"，否则 → "run"（逻辑不变）
    let job_type = if input.resume.is_some() { "resume" } else { "run" };

    // 4. 状态校验（running 拦截 / waiting+resume 放行，逻辑不变）
    //    running → 422 拦截；waiting + run → 422 拦截；其余放行

    // 5. 提取 input_text（run 模式取 messages 末条 user 消息）/ 构造 extra（逻辑不变）
    let input_text = if job_type == "run" { extract_input_text(&input.messages) } else { None };
    let extra = build_extra(&input);

    // 6. 写入 agent_run_jobs（operator::insert 返回插入后的 Model，含雪花 id）
    let active = run_job::ActiveModel { /* 字段填充与现状一致 */ };
    let job = operator::insert(&state.db, active).await?;

    // 7. 返回 JSON 受理响应（ADR-026 决策 1：纯触发，不再升级为 SSE）
    Ok(Json(ChatAcceptResponse {
        conversation_id,
        job_id: job.id,
        status: "accepted".into(),
        job_type: job_type.into(),
    }))
}

/// 校验 conversation 归属（tenant 隔离 + 软删 + user 归属）——POST /chat 与 GET /chat/stream 共用
///
/// 从 `chat_run` 原内联逻辑抽取（同模块内改造，不重复建设）：
/// - `find_by_id` + `tenant_id` 过滤 + `deleted_at IS NULL`，不存在 → `NotFound`
/// - `conv.user_id != auth.user_id` → `Unauthorized`（语义与现状一致，不含管理员豁免逻辑）
///
/// # 返回
/// 校验通过返回 conversation 实体（POST 侧后续读取 `status` 做状态校验）。
pub(crate) async fn validate_conversation_ownership(
    db: &sea_orm::DatabaseConnection,
    auth: &AuthUser,
    conversation_id: i64,
) -> Result<conversation::Model, ApiError> {
    // 1. find_by_id + tenant 过滤 + deleted_at 过滤
    // 2. 不存在 → Err(ApiError::NotFound("conversation 不存在"))
    // 3. conv.user_id != auth.user_id → Err(ApiError::Unauthorized("无权操作此 conversation"))
    // 4. 通过 → Ok(conv)
    { ... }
}

// extract_input_text / build_extra：保留，零改动
```

---

## 调用关系

```
POST /chat
   │ Json(RunAgentInput)
   ▼
chat_run
   ├─ validate_conversation_ownership(db, auth, conversation_id)  ← 抽取（步骤 04 复用）
   ├─ 状态校验（running / waiting 拦截，不变）
   ├─ operator::insert(agent_run_jobs)  → job Model（含 id）
   └─ Json(ChatAcceptResponse { conversationId, jobId, status, jobType })  → 200
```

---

## 设计要点

1. **改动收敛**：删除步骤 7 的 `create_agui_sse_stream(...).into_response()` 调用与 `axum::response::Response` 返回类型（`chat_run` 返回 `Result<Json<ChatAcceptResponse>, ApiError>`），其余（解析 / 归属 / job_type / 状态校验 / 提取 / 入队）逐行保留——ADR-026 决策 1 的「请求体与现行完全一致，状态校验语义不变」落在代码上就是只动返回侧。

2. **归属校验抽取的理由**：POST 与 GET 需要**同一套**鉴权语义（tenant 隔离 + 软删 + user 归属）。抽取为模块内 `pub(crate)` helper 后，两处不会各自演化出不同行为；helper 返回 `conversation::Model` 而非 `()`，POST 侧后续状态校验直接读取 `conv.status`，避免二次查询。属「当前模块内已有实现 → 改造/抽取，不重复建设」（复用决策树末支）。

3. **`status: "accepted"` 是受理语义而非队列状态**：job 在 DB 中实际状态为 `"pending"`（队列中），响应层用 `"accepted"` 表达「发送已受理」的 HTTP 语义，避免前端把队列中间态当业务态消费；若未来需要暴露 job 级状态查询，另立端点，不在本响应膨胀字段。

4. **`job_id` 回传的价值**：`operator::insert` 返回插入后的 Model（雪花 id），回传后前端持有「本次发送」的追踪句柄（排障 / 与受理时间对账），代价仅一个字段；序列化经 `serialize_snowflake_id` 为 string（ADR-015，步骤 01 已定义）。

5. **`chat_health` 保留**：可用性探测端点与本次改造无关，零改动。

6. **边界情况**：`operator::insert` 失败 → `?` 传播为 `ApiError::Internal`（500，不泄露内部细节，api-contract §2）；`waiting + resume` 放行语义、`running` 拦截语义与改造前逐字一致，防并发 run 的守护不变。
