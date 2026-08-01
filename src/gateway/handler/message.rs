//! Message handler：消息资源的增删改查（声明式框架）。
//!
//! - DTO 定义在 `shared/schema/chat`，与 DB Entity 分离
//! - AppState 使用 `crate::gateway::AppState` 全局共享状态
//! - 路由注册通过 [`message_group`] 返回 `Group`，由 `router.rs` 挂载

use futures::future::BoxFuture;
use sea_orm::{EntityTrait, Set};
use serde::Deserialize;

use crate::gateway::error::ApiError;
use crate::gateway::handler::{Endpoint, Group, NoBody, NoQuery, Req};
use crate::gateway::AppState;
use crate::shared::db::{operator, reader};
use crate::shared::models::base;
use crate::shared::models::chat::message;
use crate::shared::schema::chat::{
    CreateMessageRequest, ListMessageQuery, Message, UpdateMessageRequest,
};
use crate::shared::schema::common::{PaginatedResult, Pagination};

// ── Path 参数提取 ──

/// 路径参数 `{id}` 提取结构。
#[derive(Deserialize)]
struct MessagePath {
    id: i64,
}

// ── Entity Model → DTO ──

fn model_to_dto(m: message::Model) -> Message {
    Message {
        id: m.id,
        tenant_id: m.tenant_id,
        conversation_id: m.conversation_id,
        role: m.role,
        content: m.content,
        token_count: m.token_count,
        created_at: m.created_at,
        updated_at: m.updated_at,
    }
}

// ── handler 函数：只写业务逻辑，body / query / path 已注入 ──

/// 创建消息（POST /message/create）
async fn create_message(
    state: AppState,
    req: Req<CreateMessageRequest, NoQuery>,
) -> Result<Message, ApiError> {
    let body = req.body();

    let active = message::ActiveModel {
        id: Set(base::next_id()),
        conversation_id: Set(body.conversation_id),
        role: Set(body.role.clone()),
        content: Set(body.content.clone()),
        token_count: Set(body.token_count),
        tenant_id: Set(0), // TODO: 从 JWT Claims 提取
        ..Default::default()
    };

    let model = operator::insert(&state.db, active).await?;
    Ok(model_to_dto(model))
}

/// 查询单条消息（GET /message/{id}）
async fn get_message(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<Message, ApiError> {
    let path: MessagePath = req.path()?;
    let model = reader::one(&state.db, message::Entity::find_by_id(path.id))
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("消息 {} 不存在", path.id)))?;
    Ok(model_to_dto(model))
}

/// 分页查询消息列表（GET /message/list）
///
/// 支持按 `conversation_id` 过滤，`page` / `per_page` 分页。
async fn list_messages(
    state: AppState,
    req: Req<NoBody, ListMessageQuery>,
) -> Result<PaginatedResult<Vec<Message>>, ApiError> {
    use sea_orm::{ColumnTrait, QueryFilter};

    let q = req.query();
    let pager = Pagination::new(q.page, q.per_page);

    let mut query = message::Entity::find();
    if let Some(cid) = q.conversation_id {
        query = query.filter(message::Column::ConversationId.eq(cid));
    }

    let result = reader::list(&state.db, query, &pager).await?;
    let items: Vec<Message> = result.items.into_iter().map(model_to_dto).collect();

    Ok(PaginatedResult {
        items,
        total: result.total,
        page: result.page,
        per_page: result.per_page,
        total_pages: result.total_pages,
    })
}

/// 更新消息（PUT /message/{id}）
///
/// 仅更新请求中提供的字段，未提供的不变。
async fn update_message(
    state: AppState,
    req: Req<UpdateMessageRequest, NoQuery>,
) -> Result<Message, ApiError> {
    let path: MessagePath = req.path()?;
    let body = req.body();

    let model = reader::one(&state.db, message::Entity::find_by_id(path.id))
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("消息 {} 不存在", path.id)))?;

    let mut active: message::ActiveModel = model.into();
    if let Some(role) = &body.role {
        active.role = Set(role.clone());
    }
    if let Some(content) = &body.content {
        active.content = Set(content.clone());
    }
    if let Some(tc) = body.token_count {
        active.token_count = Set(Some(tc));
    }

    let model = operator::update(&state.db, active).await?;
    Ok(model_to_dto(model))
}

/// 删除消息（DELETE /message/{id}）
async fn delete_message(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<Message, ApiError> {
    let path: MessagePath = req.path()?;

    let model = reader::one(&state.db, message::Entity::find_by_id(path.id))
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("消息 {} 不存在", path.id)))?;

    let active: message::ActiveModel = model.clone().into();
    operator::delete(&state.db, active).await?;
    Ok(model_to_dto(model))
}

// ── handler 包装：满足 HandlerFn 的 BoxFuture 约束 ──

fn create_message_handler(
    state: AppState,
    req: Req<CreateMessageRequest, NoQuery>,
) -> BoxFuture<'static, Result<Message, ApiError>> {
    Box::pin(create_message(state, req))
}

fn get_message_handler(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> BoxFuture<'static, Result<Message, ApiError>> {
    Box::pin(get_message(state, req))
}

fn list_messages_handler(
    state: AppState,
    req: Req<NoBody, ListMessageQuery>,
) -> BoxFuture<'static, Result<PaginatedResult<Vec<Message>>, ApiError>> {
    Box::pin(list_messages(state, req))
}

fn update_message_handler(
    state: AppState,
    req: Req<UpdateMessageRequest, NoQuery>,
) -> BoxFuture<'static, Result<Message, ApiError>> {
    Box::pin(update_message(state, req))
}

fn delete_message_handler(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> BoxFuture<'static, Result<Message, ApiError>> {
    Box::pin(delete_message(state, req))
}

// ── 声明式路由注册 ──

/// 消息资源路由组，包含完整 CRUD。
pub fn message_group() -> Group<AppState> {
    Group::new("message", "消息管理接口", "/message")
        .endpoint(Endpoint::new(
            "/create",
            "POST",
            "创建消息",
            create_message_handler,
        ))
        .endpoint(Endpoint::new(
            "/list",
            "GET",
            "分页查询消息列表",
            list_messages_handler,
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "GET",
            "查询单条消息",
            get_message_handler,
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "PUT",
            "更新消息",
            update_message_handler,
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "DELETE",
            "删除消息",
            delete_message_handler,
        ))
}
