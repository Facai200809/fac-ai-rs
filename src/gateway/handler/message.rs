//! Message handler 示例：演示如何通过 `Endpoint<Body, Query>` + `Req<Body, Query>` + `Group` 声明式定义接口。
//!
//! - POST：`Req<CreateMessageRequest, NoQuery>`，body 由框架自动反序列化
//! - GET：`Req<NoBody, ListMessageQuery>`，query 由框架自动反序列化
//! - Path 参数通过 `req.path::<T>()` 运行时提取，不自动校验

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::gateway::error::ApiError;
use crate::gateway::handler::{Endpoint, Group, NoBody, NoQuery, Req};

// ── AppState（复用 example 中的定义，后续统一到 gateway/mod.rs）──

#[derive(Clone)]
pub struct AppState {
    pub db: sea_orm::DatabaseConnection,
}

// ── 请求 / 响应 DTO ──

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateMessageRequest {
    pub conversation_id: i64,
    pub role: String,
    pub content: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CreateMessageResponse {
    pub id: i64,
    pub conversation_id: i64,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListMessageQuery {
    pub conversation_id: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MessageListResponse {
    pub items: Vec<MessageItem>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MessageItem {
    pub id: i64,
    pub role: String,
    pub content: String,
}

// ── handler 函数：只写业务逻辑，body / query 已注入 ──

/// 创建消息（POST /message/create）
///
/// `req.body()` 返回框架已反序列化好的 `&CreateMessageRequest`，不可能失败。
/// 反序列化失败时框架直接返回 422，不会进入此函数。
async fn create_message(
    state: AppState,
    req: Req<CreateMessageRequest, NoQuery>,
) -> Result<CreateMessageResponse, ApiError> {
    use crate::shared::models::base;
    use crate::shared::models::chat::message;
    use sea_orm::{ActiveModelTrait, Set};

    let body = req.body(); // &CreateMessageRequest

    let active = message::ActiveModel {
        id: Set(base::next_id()),
        conversation_id: Set(body.conversation_id),
        role: Set(body.role.clone()),
        content: Set(body.content.clone()),
        token_count: Set(None),
        tenant_id: Set(0), // TODO: 从 JWT Claims 提取
        ..Default::default()
    };

    let model = active.insert(&state.db).await?; // DbErr → ApiError::Internal → 500

    Ok(CreateMessageResponse {
        id: model.id,
        conversation_id: model.conversation_id,
    })
}

/// 查询消息列表（GET /message/list）
///
/// GET 无请求体，Body 类型为 `NoBody`。
/// 查询参数由框架自动反序列化，`req.query()` 返回 `&ListMessageQuery`，不可能失败。
async fn list_messages(
    state: AppState,
    req: Req<NoBody, ListMessageQuery>,
) -> Result<MessageListResponse, ApiError> {
    use crate::shared::models::chat::message;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

    let q = req.query(); // &ListMessageQuery

    let mut query = message::Entity::find();
    if let Some(cid) = q.conversation_id {
        query = query.filter(message::Column::ConversationId.eq(cid));
    }

    let models = query.all(&state.db).await?;

    let items = models
        .into_iter()
        .map(|m| MessageItem {
            id: m.id,
            role: m.role,
            content: m.content,
        })
        .collect();

    Ok(MessageListResponse { items })
}

// ── 声明式路由注册 ──

/// 将 handler 包装为 `BoxFuture`，满足 `HandlerFn` trait 约束。
fn create_message_handler(
    state: AppState,
    req: Req<CreateMessageRequest, NoQuery>,
) -> BoxFuture<'static, Result<CreateMessageResponse, ApiError>> {
    Box::pin(create_message(state, req))
}

fn list_messages_handler(
    state: AppState,
    req: Req<NoBody, ListMessageQuery>,
) -> BoxFuture<'static, Result<MessageListResponse, ApiError>> {
    Box::pin(list_messages(state, req))
}

/// 消息管理路由组。
///
/// 使用方式：
/// ```ignore
/// let router = message_group().initialize(parent_router);
/// ```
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
            "查询消息列表",
            list_messages_handler,
        ))
}
