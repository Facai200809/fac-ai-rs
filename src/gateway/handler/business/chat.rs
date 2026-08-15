//! Chat handler——AG-UI 协议入口（POST /chat 纯触发 + GET /chat/stream 订阅，ADR-026）。
//!
//! 不使用声明式 Endpoint 框架（POST 返回 JSON 受理响应、GET 返回 SSE 流），直接注册为 axum handler。
//!
//! 流程：
//! - POST /chat：鉴权 → 校验 conversation 归属 → 状态校验 → 写入 agent_run_jobs PG 队列 → 返回 JSON 受理响应
//! - GET /chat/stream：鉴权 → 校验 conversation 归属 → 桥接 Redis pub/sub（订阅就绪 + 透传 AG-UI 事件）

// selfcheck:ignore-coverage — SSE handler 含网络 IO，集成测试覆盖

use axum::extract::{Query, State};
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
use crate::shared::schema::chat::{ChatAcceptResponse, ChatStreamQuery};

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
    // 1. 解析 threadId → conversation_id
    let conversation_id: i64 = input
        .thread_id
        .parse()
        .map_err(|_| ApiError::Validation("threadId 必须为数字（conversation_id）".into()))?;

    // 2. 校验 conversation 归属（tenant_id + user_id + 软删）——与 GET /chat/stream 共用 helper
    let conv = validate_conversation_ownership(&state.db, &auth, conversation_id).await?;

    // 3. 判定 job_type：resume 存在 → "resume"，否则 → "run"
    let job_type = if input.resume.is_some() {
        "resume"
    } else {
        "run"
    };

    // 4. 状态校验（防并发 run + waiting 误发新消息，语义与改造前一致）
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
    let job = operator::insert(&state.db, active).await?;

    // 8. 返回 JSON 受理响应（ADR-026 决策 1：纯触发，job 入队确认）
    Ok(Json(ChatAcceptResponse {
        conversation_id,
        job_id: job.id,
        status: "accepted".into(),
        job_type: job_type.into(),
    }))
}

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

    // 2. 校验 conversation 归属（复用 validate_conversation_ownership，与 POST /chat 同语义）
    validate_conversation_ownership(&state.db, &auth, conversation_id).await?;

    // 3. 桥接 Redis（订阅就绪事件注入 + 终态关流由 bridge 内部完成）
    let sse = create_agui_sse_stream(state.redis_url.clone(), conversation_id);
    Ok(sse.into_response())
}

/// 校验 conversation 归属（tenant 隔离 + 软删 + user 归属）——POST /chat 与 GET /chat/stream 共用
///
/// 从 `chat_run` 原内联逻辑抽取（同模块内改造，不重复建设）：
/// - `find_by_id` + `tenant_id` 过滤 + `deleted_at IS NULL`，不存在 → `NotFound`
/// - `conv.user_id != auth.user_id` → `Unauthorized`（语义与现状一致，不含管理员豁免逻辑）
///
/// # 返回
/// 校验通过返回 conversation 实体（POST 侧后续读取 `status` 做状态校验，避免二次查询）。
pub(crate) async fn validate_conversation_ownership(
    db: &sea_orm::DatabaseConnection,
    auth: &AuthUser,
    conversation_id: i64,
) -> Result<conversation::Model, ApiError> {
    // 1. find_by_id + tenant 过滤 + 软删过滤
    let conv = conversation::Entity::find_by_id(conversation_id)
        .filter(conversation::Column::TenantId.eq(auth.tenant_id))
        .filter(conversation::Column::DeletedAt.is_null())
        .one(db)
        .await?
        .ok_or_else(|| ApiError::NotFound("conversation 不存在".into()))?;

    // 2. 归属校验：conversation 的 user_id 必须与当前用户匹配
    if conv.user_id != auth.user_id {
        return Err(ApiError::Unauthorized("无权操作此 conversation".into()));
    }

    // 3. 通过 → 返回实体（调用方读取 status 等字段）
    Ok(conv)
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
