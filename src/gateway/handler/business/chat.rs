//! Chat handler——AG-UI 协议入口（POST /chat）。
//!
//! 不使用声明式 Endpoint 框架（返回 SSE 流而非 Serialize JSON），直接注册为 axum handler。
//!
//! 流程：鉴权 → 校验 conversation 归属 → 写入 agent_run_jobs PG 队列 → 返回 SSE 流。
//! SSE 流桥接 Redis pub/sub，收到 RUN_FINISHED / RUN_ERROR 后关闭。

// selfcheck:ignore-coverage — SSE handler 含网络 IO，集成测试覆盖

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::gateway::error::ApiError;
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::service::sse::create_agui_sse_stream;
use crate::gateway::AppState;
use crate::shared::db::operator;
use crate::shared::models::agent::run_job;
use crate::shared::models::chat::conversation;
use crate::shared::schema::agui::RunAgentInput;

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
    let conversation_id: i64 = input
        .thread_id
        .parse()
        .map_err(|_| ApiError::Validation("threadId 必须为数字（conversation_id）".into()))?;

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

    // 5. 提取 input_text（run 模式从 messages 末条 user 消息提取）
    let input_text = if job_type == "run" {
        extract_input_text(&input.messages)
    } else {
        None
    };

    // 6. 构造 extra（forwardedProps / tools / state / context，原样 JSONB 存储）
    let extra = build_extra(&input);

    // 7. 写入 agent_run_jobs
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

    // 8. 返回 SSE 流（订阅 redis agent:stream:{conversation_id}）
    let sse = create_agui_sse_stream(state.redis_url.clone(), conversation_id);
    Ok(sse.into_response())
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
