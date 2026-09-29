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

use crate::gateway::handler::view::{Create, Resource};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::chat::message;
use crate::shared::schema::chat::{CreateMessageRequest, MessageRecord, UpdateMessageRequest};

// ── 声明式路由注册 ──

/// 消息资源路由组，包含完整 CRUD（声明式 View）。
///
/// **显式声明「无归属作用域」**（ADR-059 决策 4，不是遗漏）：本资源的 `List` 仅声明
/// 可过滤字段 `conversation_id`、未声明任何归属作用域，故 `Detail` / `Update` / `Delete`
/// 按现状对齐（同样无作用域）。
///
/// 遗留风险（已登记，需另立决策收紧）：`chat_messages` 是多租户表（有 `tenant_id`），
/// 因此 `GET` / `PUT` / `DELETE /message/{id}` 对任意登录用户可达任意租户的消息行；
/// 且 `message::Create` 闭包只填 `auth.tenant_id`、不校验 `conversation_id` 归属。
/// 这属于「收紧」而非「对齐」（`List` 本身就没有租户过滤），超出 ADR-059 授权范围。
pub fn group() -> Namespace<AppState> {
    let res = Resource::unscoped();

    let list = res
        .list::<message::Entity, MessageRecord>()
        .filters(vec!["conversation_id"])
        .description("分页查询消息列表");

    let detail = res
        .detail::<message::Entity, MessageRecord>()
        .description("查询单条消息");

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

    let update = res
        .update::<message::Entity, UpdateMessageRequest, MessageRecord>(|model, _auth, body| {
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

    let delete = res
        .delete::<message::Entity, MessageRecord>()
        .description("删除消息");

    Namespace::new("message", "消息管理接口", "/message")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
