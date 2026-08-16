//! Chat handler——AG-UI 协议入口（POST /chat）+ 协作式停止（POST /chat/stop，ADR-025）。
//!
//! 不使用声明式 Endpoint 框架（返回 SSE 流而非 Serialize JSON），直接注册为 axum handler。
//!
//! 流程（/chat）：鉴权 → 校验 conversation 归属 → 状态校验（running / waiting / 未收口 job）→
//! 入队清除取消标志（决策 8）→ 写入 agent_run_jobs PG 队列 → 返回 SSE 流。
//! 流程（/chat/stop）：鉴权 → 归属校验 → 幂等三分支（accepted / waiting_hint / noop，决策 4）。
//! SSE 流桥接 Redis pub/sub，收到 RUN_FINISHED / RUN_ERROR 后关闭。

// selfcheck:ignore-coverage — SSE handler 含网络 IO，集成测试覆盖

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

use crate::gateway::error::ApiError;
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::service::sse::create_agui_sse_stream;
use crate::gateway::AppState;
use crate::shared::db::operator;
use crate::shared::models::agent::run_job;
use crate::shared::models::chat::conversation;
use crate::shared::redis::cancel as cancel_flag;
use crate::shared::schema::agui::RunAgentInput;
use crate::shared::schema::chat::{ChatStopInput, ChatStopResponse};

/// POST /chat — 启动 agent run（AG-UI 协议入口）
///
/// 接收 AG-UI RunAgentInput，将任务写入 PG 队列，同时返回 SSE 流桥接 Redis 事件。
/// Worker 进程（未来实现）消费队列执行 LoopEngine 并通过 Redis pub/sub 发布 AG-UI 事件。
pub async fn chat_run(
    State(state): State<AppState>,
    auth: axum::Extension<AuthUser>,
    Json(input): Json<RunAgentInput>,
) -> Result<Response, ApiError> {
    // 1. 解析 threadId → conversation_id
    let conversation_id = parse_thread_id(&input.thread_id)?;

    // 2. 校验 conversation 归属（tenant_id + user_id）
    let conv = conversation::Entity::find_by_id(conversation_id)
        .filter(conversation::Column::TenantId.eq(auth.tenant_id))
        .filter(conversation::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound("conversation 不存在".into()))?;

    // 归属校验：conversation 的 user_id 必须与当前用户匹配（管理员除外）
    if conv.user_id != auth.user_id {
        return Err(ApiError::Unauthorized("无权操作此 conversation".into()));
    }

    // 3. 判定 job_type：resume 存在 → "resume"，否则 → "run"
    let job_type = if input.resume.is_some() {
        "resume"
    } else {
        "run"
    };

    // 4. 状态校验（防并发 run + waiting 误发新消息）
    //    - running：拦截所有请求（防并发）
    //    - waiting：仅放行 resume（恢复挂起），run 拦截（需先回答待决问题）
    match conv.status.as_str() {
        "running" => {
            return Err(ApiError::Validation(
                "conversation 正在运行中，请等待当前 run 完成".into(),
            ));
        }
        "waiting" if job_type == "run" => {
            return Err(ApiError::Validation(
                "你有一个待回答的问题，需要回答后才能继续！".into(),
            ));
        }
        _ => {}
    }

    // 4c. 【决策 9】未收口 job 拦截——pending/claimed 窗口（conversation.status 尚未置 running，
    //     a/b 放行处）双提交闭合：一个会话同一时刻至多一个未收口 run。
    //     与 /chat/stop 写标志共用同一查询点（同一事实源）。
    if has_unclosed_job(&state.db, conversation_id).await? {
        return Err(ApiError::Validation(
            "会话存在未收口 job（上一条消息仍在处理中），请稍后再试".into(),
        ));
    }

    // 5. 【决策 8】入队清除取消标志——仅到达此处（校验全通过、job 确定入队）才清除。
    //    失败 → 拒绝入队（500 可重试）：若 DEL 失败仍入队，残留标志会在入口被消费 → 误杀新 run，
    //    决策 5「入口 DEL 只可能消费本次入队之后写入的合法停止标志」论断以入队清除成功为前提。
    cancel_flag::clear_cancel_flag(&state.redis_pool, conversation_id).await?;

    // 6. 提取 input_text（run 模式从 messages 末条 user 消息提取）
    let input_text = if job_type == "run" {
        extract_input_text(&input.messages)
    } else {
        None
    };

    // 7. 构造 extra（forwardedProps / tools / state / context，原样 JSONB 存储）
    let extra = build_extra(&input);

    // 8. 写入 agent_run_jobs
    let active = run_job::ActiveModel {
        tenant_id: sea_orm::Set(auth.tenant_id),
        conversation_id: sea_orm::Set(conversation_id),
        user_id: sea_orm::Set(auth.user_id),
        job_type: sea_orm::Set(job_type.into()),
        input_text: sea_orm::Set(input_text),
        resume_payload: sea_orm::Set(input.resume.as_ref().map(|r| {
            serde_json::to_value(r).unwrap_or(serde_json::Value::Null)
        })),
        run_id_hint: sea_orm::Set(input.run_id.clone()),
        extra: sea_orm::Set(extra),
        status: sea_orm::Set("pending".into()),
        error_message: sea_orm::Set(None),
        claimed_at: sea_orm::Set(None),
        completed_at: sea_orm::Set(None),
        ..Default::default()
    };
    operator::insert(&state.db, active).await?;

    // 9. 返回 SSE 流（订阅 redis agent:stream:{conversation_id}）
    let sse = create_agui_sse_stream(state.redis_url.clone(), conversation_id);
    Ok(sse.into_response())
}

/// 解析 threadId → conversation_id（/chat 与 /chat/stop 共用）
///
/// threadId 为雪花 ID 的十进制字符串（ADR-015）；非数字 → 422 Validation。
pub(crate) fn parse_thread_id(thread_id: &str) -> Result<i64, ApiError> {
    thread_id
        .parse()
        .map_err(|_| ApiError::Validation("threadId 必须为数字（conversation_id）".into()))
}

/// 判定会话是否存在未收口 job（pending / claimed，含 run 执行中）
///
/// 与 /chat/stop 写标志共用同一查询点（ADR-025 决策 9：「同一查询点、同一语义——
/// 一个会话同一时刻至多一个未收口 run」）。软删行不参与（历史删除记录不阻塞新入队）。
pub(crate) async fn has_unclosed_job(
    db: &sea_orm::DatabaseConnection,
    conversation_id: i64,
) -> anyhow::Result<bool> {
    let n = run_job::Entity::find()
        .filter(run_job::Column::ConversationId.eq(conversation_id))
        .filter(run_job::Column::Status.is_in(["pending", "claimed"]))
        .filter(run_job::Column::DeletedAt.is_null())
        .count(db)
        .await?;
    Ok(n > 0)
}

/// POST /chat/stop — 协作式停止 run（ADR-025 决策 4）
///
/// 幂等语义三分支：
/// - 存在未收口 job（pending / claimed，含 run 执行中）→ 写入取消标志 `agent:cancel:{id}`，
///   返回 `accepted`（覆盖「job 已入队、run 尚未开始」窗口，run 入口原子 DEL 判定即停）
/// - `conversation.status == "waiting"` → 返回 `waiting_hint`，**不写标志**（已知限制：
///   waiting 无未收口 run 可停；取消挂起须走 resume 决策，真正停止需 resume 后 run 运行中再次 stop）
/// - 已结束（completed / stopped / failed / budget_exhausted，且无未收口 job）→ 返回 `noop`，不写标志
///
/// 归属校验同 POST /chat：tenant_id + user_id + deleted_at。
pub async fn chat_stop(
    State(state): State<AppState>,
    auth: axum::Extension<AuthUser>,
    Json(input): Json<ChatStopInput>,
) -> Result<Json<ChatStopResponse>, ApiError> {
    // 1. threadId 解析 → conversation_id（同 chat_run）
    let conversation_id = parse_thread_id(&input.thread_id)?;

    // 2. 归属校验（同 chat_run）：tenant + user + deleted_at
    let conv = conversation::Entity::find_by_id(conversation_id)
        .filter(conversation::Column::TenantId.eq(auth.tenant_id))
        .filter(conversation::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound("conversation 不存在".into()))?;
    if conv.user_id != auth.user_id {
        return Err(ApiError::Unauthorized("无权操作此 conversation".into()));
    }

    // 3. 分支判定（未收口 job 优先——与 /chat 准入共用同一事实源）
    if has_unclosed_job(&state.db, conversation_id).await? {
        // 写标志（Redis 故障 → 500，用户可重试；ADR-025 负面后果）
        cancel_flag::set_cancel_flag(&state.redis_pool, conversation_id).await?;
        Ok(Json(ChatStopResponse {
            status: "accepted".into(),
            message: "已受理停止请求，run 将在下一安全点停止".into(),
        }))
    } else if conv.status == "waiting" {
        Ok(Json(ChatStopResponse {
            status: "waiting_hint".into(),
            message: "会话挂起中（等待决策）。停止挂起请先 resume 提交决策，run 运行中可再次停止".into(),
        }))
    } else {
        // completed / stopped / failed / budget_exhausted / active 且无未收口 job —— 无 run 可停
        Ok(Json(ChatStopResponse {
            status: "noop".into(),
            message: "当前无运行中的 run，无需停止".into(),
        }))
    }
}

/// 从 messages 末条 user 消息提取文本内容
///
/// AG-UI 协议的 messages 是完整对话历史，MAS 仅取末条 user 消息作为本轮输入
/// （完整历史从 DB 加载，客户端传入的历史不覆盖 DB）。
pub(crate) fn extract_input_text(messages: &[crate::shared::schema::agui::AguiMessage]) -> Option<String> {
    messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .and_then(|m| m.content.clone())
        .filter(|s| !s.is_empty())
}

/// 将 AG-UI 扩展字段（tools / state / context / forwardedProps）打包为 extra JSON
pub(crate) fn build_extra(input: &RunAgentInput) -> Option<serde_json::Value> {
    let has_extra = input.tools.is_some()
        || input.state.is_some()
        || input.context.is_some()
        || input.forwarded_props.is_some();
    if !has_extra {
        return None;
    }
    Some(serde_json::json!({
        "tools": input.tools,
        "state": input.state,
        "context": input.context,
        "forwardedProps": input.forwarded_props,
    }))
}

/// 健康检查端点——chat 端点是否可用（用于前端探测）
pub async fn chat_health() -> impl IntoResponse {
    (axum::http::StatusCode::OK, Json(serde_json::json!({"status": "ok"})))
}
