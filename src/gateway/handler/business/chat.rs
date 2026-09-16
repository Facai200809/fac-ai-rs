//! Chat handler——AG-UI 协议入口（POST /chat 纯触发 + GET /chat/stream 订阅，ADR-026）
//! + 协作式停止（POST /chat/stop，ADR-025）。
//!
//! 不使用声明式 Endpoint 框架（POST /chat、POST /chat/stop 返回 JSON、GET /chat/stream
//! 返回 SSE 流），直接注册为 axum handler。
//!
//! 流程：
//! - POST /chat：鉴权 → 校验 conversation 归属 → 状态校验（running / waiting / 未收口 job）→
//!   入队清除取消标志（决策 8）→ 写入 agent_run_jobs PG 队列 → 返回 JSON 受理响应
//! - GET /chat/stream：鉴权 → 校验 conversation 归属 → 桥接 Redis pub/sub（订阅就绪 + 透传 AG-UI 事件）
//! - POST /chat/stop：鉴权 → 归属校验 → 幂等三分支（accepted / waiting_hint / noop，决策 4）
//! SSE 流桥接 Redis pub/sub，收到 RUN_FINISHED / RUN_ERROR 后关闭。

// selfcheck:ignore-coverage — SSE handler 含网络 IO，集成测试覆盖

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter,
};

use crate::gateway::error::ApiError;
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::service::sse::create_agui_sse_stream;
use crate::gateway::AppState;
use crate::shared::db::operator;
use crate::shared::models::agent::{run_job, run_snapshot};
use crate::shared::models::chat::{conversation, message};
use crate::shared::redis::cancel as cancel_flag;
use crate::shared::schema::agui::RunAgentInput;
use crate::shared::schema::chat::{
    ChatAcceptResponse, ChatStopInput, ChatStopResponse, ChatStreamQuery, ContentBlock, Message,
};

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
    let conversation_id = parse_thread_id(&input.thread_id)?;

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

    // 6. 提取输入（run 模式）：末条 user 内容块。
    //    落库用**原始块**（原样保存，前端按用户输入展示，不掺拼接文本）；
    //    input_text 用补齐文件路径提示后的文本（仅作为发给 LLM 的提示词，
    //    不落库、不展示），保证纯 file 消息（无 text 块）也派生非空 input_text
    //    （job.input_text 非空 → worker has_input=true → batch 语义完整）。
    let raw_blocks = if job_type == "run" {
        extract_input_blocks(&input.messages)
    } else {
        None
    };
    let input_text = raw_blocks
        .as_ref()
        .map(|b| augment_file_blocks(b.clone()))
        .and_then(|b| blocks_to_text(&b));

    // 7. 构造 extra（forwardedProps / tools / state / context，原样 JSONB 存储）
    let extra = build_extra(&input);

    // 8. 事务：收到消息先即时保存用户消息（ADR-048）+ 写入 agent_run_jobs
    let tx = operator::begin(&state.db).await?;

    // 8a. 用户消息即时落盘（run 模式 + 有输入，与 job 同事务，失败整体回滚）：
    //     坐标 batch = run_snapshot.batch + 1（无快照 → 1）、turn = None，与 run_core
    //     start_batch() 后取到的 batch 一致；LoopEngine 恢复历史按 batch 命中该消息后
    //     幂等跳过（不重复写）。resume 不新增用户消息，不落盘。
    //     content 保存**原始块**（原样），文件路径提示只在 input_text（LLM 提示词）中拼接。
    if job_type == "run" {
        if let Some(blocks) = &raw_blocks {
            let next_batch = run_snapshot::Entity::find()
                .filter(run_snapshot::Column::ConversationId.eq(conversation_id))
                .filter(run_snapshot::Column::DeletedAt.is_null())
                .one(&tx)
                .await?
                .map(|s| s.batch + 1)
                .unwrap_or(1);
            let user_msg = Message::user_content(blocks.clone());
            let active = message::ActiveModel {
                tenant_id: sea_orm::Set(auth.tenant_id),
                conversation_id: sea_orm::Set(conversation_id),
                role: sea_orm::Set("user".into()),
                content: sea_orm::Set(serde_json::to_value(&user_msg.content)?),
                token_count: sea_orm::Set(None),
                batch: sea_orm::Set(Some(next_batch)),
                turn: sea_orm::Set(None),
                ..Default::default()
            };
            message::ActiveModel::insert(active, &tx).await?;
        }
    }

    // 8b. 写入 agent_run_jobs（同事务）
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
    let job = run_job::ActiveModel::insert(active, &tx).await?;
    tx.commit().await?;

    // 9. 返回 JSON 受理响应（ADR-026 决策 1：纯触发，job 入队确认）
    Ok(Json(ChatAcceptResponse {
        conversation_id: conversation_id.into(),
        job_id: job.id.into(),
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
    let conv = validate_conversation_ownership(&state.db, &auth, conversation_id).await?;

    // 3. 桥接 Redis（订阅就绪事件注入 + 终态关流由 bridge 内部完成）
    //    运行态判定：仅 running 会话补发，非 running 前端走 REST 拉历史（ADR-049）
    let sse = create_agui_sse_stream(
        state.redis_pool.clone(),
        conversation_id,
        &conv.status,
    );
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
/// 幂等语义（四分支）：
/// - 存在未收口 job（pending / claimed，含 run 执行中）→ 写入取消标志 `agent:cancel:{id}`，
///   返回 `accepted`（覆盖「job 已入队、run 尚未开始」窗口，run 入口原子 DEL 判定即停）
/// - `conversation.status == "waiting"` → 返回 `waiting_hint`，**不写标志**（已知限制：
///   waiting 无未收口 run 可停；取消挂起须走 resume 决策，真正停止需 resume 后 run 运行中再次 stop）
/// - `conversation.status == "running"`（无未收口 job）→ 卡死状态兜底：强置 `stopped` 并返回
///   `accepted`（worker 崩溃/异常残留导致 status 卡 running，run 已不可能收口，直接清理 DB 状态）
/// - 其余已结束/空闲（completed / stopped / failed / budget_exhausted / active，且无未收口 job）
///   → 返回 `noop`，不写标志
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
    } else if conv.status == "running" {
        // 卡死状态兜底：无未收口 job 但 status 卡在 running（worker 崩溃/异常残留，
        // 后续 run 不可能再来收口）→ 强置 stopped，清理 DB 状态，解除「永远 running」。
        let now = crate::shared::models::base::now_millis();
        conversation::Entity::update_many()
            .col_expr(
                conversation::Column::Status,
                sea_orm::sea_query::Expr::value("stopped"),
            )
            .col_expr(
                conversation::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(now),
            )
            .filter(conversation::Column::Id.eq(conversation_id))
            .exec(&state.db)
            .await?;
        Ok(Json(ChatStopResponse {
            status: "accepted".into(),
            message: "检测到 run 异常残留，已强制结束会话".into(),
        }))
    } else {
        // completed / stopped / failed / budget_exhausted / active 且无未收口 job —— 无 run 可停
        Ok(Json(ChatStopResponse {
            status: "noop".into(),
            message: "当前无运行中的 run，无需停止".into(),
        }))
    }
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

/// 从 `content` 块数组合并文本（仅取 `Text` 块，`\n` 拼接），空则返回 `None`
pub(crate) fn blocks_to_text(blocks: &[ContentBlock]) -> Option<String> {
    let text = blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 从 messages 末条 user 消息提取完整内容块（text + file 等；ADR-053）
///
/// 与 [`blocks_to_text`] 共用末条 user 消息定位逻辑，但返回全部内容块（含 File 块），
/// 供用户消息持久化时完整落盘（File 块必须保存，否则历史加载后丢失文件引用）。
/// 调用方通常进一步经 [`augment_file_blocks`] 补齐文件路径提示文本块。
/// 返回 `None` 表示没有末条 user 消息或其 content 为空。
pub(crate) fn extract_input_blocks(
    messages: &[crate::shared::schema::agui::AguiMessage],
) -> Option<Vec<ContentBlock>> {
    let blocks = messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .map(|m| m.content.clone())
        .unwrap_or_default();
    if blocks.is_empty() {
        None
    } else {
        Some(blocks)
    }
}

/// 为内容块派生「文件路径提示」文本（ADR-053 用户上传文件场景）
///
/// 前端可能只传 `file` 块（无 `text` 块）。为保证 LLM 明确感知用户上传了文件，
/// 自动追加一个携带路径的 `Text` 块：
/// - 已有 `Text` 块 → 追加 `用户上传文件在：{路径}`（与原文本经 [`blocks_to_text`]
///   以 `\n` 拼接，等价于前端约定 `"{user_input} \n 用户上传文件在：{路径}"`）
/// - 无 `Text` 块（缺省）→ 追加兜底 `用户传了个文件在{路径}但是什么都没说`
///
/// **仅用于派生 `job.input_text`（发给 LLM 的提示词）**，返回结果**不落库**——
/// messages 表保存原始块原样（前端按用户输入展示，不掺拼接文本，ADR-053 决策 6 修订）。
/// 保证纯 file 消息 `input_text` 非空、batch 语义完整（`start_batch` 正常触发）。
pub(crate) fn augment_file_blocks(blocks: Vec<ContentBlock>) -> Vec<ContentBlock> {
    let paths: Vec<&str> = blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::File { path } => Some(path.as_str()),
            _ => None,
        })
        .collect();
    if paths.is_empty() {
        return blocks;
    }
    let hint = paths.join("、");
    let has_text = blocks.iter().any(|b| matches!(b, ContentBlock::Text { .. }));
    let text = if has_text {
        format!("用户上传文件在：{hint}")
    } else {
        format!("用户传了个文件在{hint}但是什么都没说")
    };
    let mut out = blocks;
    out.push(ContentBlock::Text { text });
    out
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
