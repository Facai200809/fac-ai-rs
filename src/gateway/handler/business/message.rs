//! Message handler：消息资源的增删改查（声明式 View 框架）。
//!
//! - DTO 定义在 `shared/schema/chat`，与 DB Entity 分离
//! - 路由注册通过 [`group`] 返回 `Group`，由 `router.rs` 挂载
//! - CRUD 端点通过声明式 View（[`List`] / [`Detail`] / [`Create`] / [`Update`] / [`Delete`]）生成，
//!   自动处理软删过滤、分页、Model → DTO 转换

// selfcheck:ignore-coverage

use sea_orm::Set;

use crate::gateway::handler::view::{active_from_body_tenant, Create, Delete, Detail, List, Update};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::chat::message;
use crate::shared::schema::chat::{CreateMessageRequest, Message, UpdateMessageRequest};

// ── 声明式路由注册 ──

/// 消息资源路由组，包含完整 CRUD（声明式 View）。
pub fn group() -> Namespace<AppState> {
    let list = List::<message::Entity, Message>::new()
        .filters(vec!["conversation_id"])
        .description("分页查询消息列表");

    let detail = Detail::<message::Entity, Message>::new().description("查询单条消息");

    let create =
        Create::<message::Entity, CreateMessageRequest, Message>::new(|_state, auth, body| {
            active_from_body_tenant!(message, body, auth, { conversation_id, role, content, token_count })
        })
        .description("创建消息");

    let update =
        Update::<message::Entity, UpdateMessageRequest, Message>::new(|model, _auth, body| {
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
            active
        })
        .description("更新消息");

    let delete = Delete::<message::Entity, Message>::new().description("删除消息");

    Namespace::new("message", "消息管理接口", "/message")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
