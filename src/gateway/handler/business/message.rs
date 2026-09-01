//! Message handler：消息资源的增删改查（声明式 View 框架）。
//!
//! - DTO 定义在 `shared/schema/chat`，与 DB Entity 分离
//! - 路由注册通过 [`group`] 返回 `Group`，由 `router.rs` 挂载
//! - CRUD 端点通过声明式 View（[`List`] / [`Detail`] / [`Create`] / [`Update`] / [`Delete`]）生成，
//!   自动处理软删过滤、分页、Model → DTO 转换
//!
//! 注意：content 字段是 `Vec<ContentBlock>`（结构化），model 层是 `Json`（serde_json::Value），
//! 不能用 `active_from_body_tenant!` 宏（宏只做 clone 赋值），需手写 ActiveModel 构造。

// selfcheck:ignore-coverage

use sea_orm::Set;

use crate::gateway::handler::view::{Create, Delete, Detail, List, Update};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::chat::message;
use crate::shared::schema::chat::{CreateMessageRequest, MessageRecord, UpdateMessageRequest};

// ── 声明式路由注册 ──

/// 消息资源路由组，包含完整 CRUD（声明式 View）。
pub fn group() -> Namespace<AppState> {
    let list = List::<message::Entity, MessageRecord>::new()
        .filters(vec!["conversation_id"])
        .description("分页查询消息列表");

    let detail = Detail::<message::Entity, MessageRecord>::new().description("查询单条消息");

    let create =
        Create::<message::Entity, CreateMessageRequest, MessageRecord>::new(|_state, auth, body| {
            // content 需要从 Vec<ContentBlock> 序列化为 Json，不能用 active_from_body_tenant! 宏
            message::ActiveModel {
                tenant_id: Set(auth.tenant_id),
                conversation_id: Set(body.conversation_id.0),
                role: Set(body.role.clone()),
                content: Set(serde_json::to_value(&body.content).unwrap_or_default()),
                token_count: Set(body.token_count),
                ..Default::default()
            }
        })
        .description("创建消息");

    let update =
        Update::<message::Entity, UpdateMessageRequest, MessageRecord>::new(|model, _auth, body| {
            let mut active: message::ActiveModel = model.into();
            if let Some(role) = &body.role {
                active.role = Set(role.clone());
            }
            if let Some(content) = &body.content {
                active.content = Set(serde_json::to_value(content).unwrap_or_default());
            }
            if let Some(tc) = body.token_count {
                active.token_count = Set(Some(tc));
            }
            active
        })
        .description("更新消息");

    let delete = Delete::<message::Entity, MessageRecord>::new().description("删除消息");

    Namespace::new("message", "消息管理接口", "/message")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
