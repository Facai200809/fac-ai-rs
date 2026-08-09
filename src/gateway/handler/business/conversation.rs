//! Conversation handler：对话资源的增删改查（声明式 View 框架）。
//!
//! 路由注册通过 [`group`] 返回 `Namespace`，由 `router.rs` 挂载。

// selfcheck:ignore-coverage

use sea_orm::Set;

use crate::gateway::handler::view::{Create, Delete, Detail, List, Update};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::chat::conversation;
use crate::shared::schema::chat::{Conversation, CreateConversationRequest, UpdateConversationRequest};

/// 对话资源路由组，包含完整 CRUD（声明式 View）。
pub fn group() -> Namespace<AppState> {
    let list = List::<conversation::Entity, Conversation>::new()
        .filters(vec!["user_id"])
        .description("分页查询对话列表");

    let detail = Detail::<conversation::Entity, Conversation>::new()
        .description("查询单条对话");

    let create =
        Create::<conversation::Entity, CreateConversationRequest, Conversation>::new(
            |_state, auth, body| {
                // user_id 由 auth.user_id 填充（ADR-016），不从 body 取
                conversation::ActiveModel {
                    tenant_id: Set(auth.tenant_id),
                    user_id: Set(auth.user_id),
                    title: Set(body.title.clone()),
                    model: Set(body.model.clone()),
                    system_prompt: Set(body.system_prompt.clone()),
                    ..Default::default()
                }
            },
        )
        .description("创建对话");

    let update =
        Update::<conversation::Entity, UpdateConversationRequest, Conversation>::new(
            |model, _auth, body| {
                let mut active: conversation::ActiveModel = model.into();
                if let Some(title) = &body.title {
                    active.title = Set(title.clone());
                }
                if let Some(m) = &body.model {
                    active.model = Set(m.clone());
                }
                if let Some(sp) = &body.system_prompt {
                    active.system_prompt = Set(Some(sp.clone()));
                }
                active
            },
        )
        .description("更新对话");

    let delete = Delete::<conversation::Entity, Conversation>::new().description("删除对话");

    Namespace::new("conversation", "对话管理接口", "/conversation")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
