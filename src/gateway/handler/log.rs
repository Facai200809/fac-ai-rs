//! Log handler：访问日志与智能体日志的增删改查（声明式 View 框架）。

use sea_orm::Set;

use crate::gateway::handler::view::{active_from_body_tenant, Create, Delete, Detail, List, Update};
use crate::gateway::handler::Group;
use crate::gateway::AppState;
use crate::shared::models::system::{access_log, agent_log};
use crate::shared::schema::system::{
    AccessLog, AgentLog, CreateAccessLogRequest, CreateAgentLogRequest,
    UpdateAccessLogRequest, UpdateAgentLogRequest,
};

/// 访问日志资源路由组，包含完整 CRUD（声明式 View）。
pub fn access_log_group() -> Group<AppState> {
    let list = List::<access_log::Entity, AccessLog>::new()
        .filters(vec!["user_id", "method", "path"])
        .description("分页查询访问日志");

    let detail = Detail::<access_log::Entity, AccessLog>::new().description("查询单条访问日志");

    let create =
        Create::<access_log::Entity, CreateAccessLogRequest, AccessLog>::new(
            |_state, auth, body| {
                active_from_body_tenant!(
                    access_log,
                    body,
                    auth,
                    { user_id, method, path, status_code, ip, duration_ms }
                )
            },
        )
        .description("创建访问日志");

    let update =
        Update::<access_log::Entity, UpdateAccessLogRequest, AccessLog>::new(
            |model, _auth, body| {
                let mut active: access_log::ActiveModel = model.into();
                if let Some(method) = &body.method {
                    active.method = Set(method.clone());
                }
                if let Some(path) = &body.path {
                    active.path = Set(path.clone());
                }
                if let Some(status_code) = body.status_code {
                    active.status_code = Set(status_code);
                }
                if let Some(ip) = &body.ip {
                    active.ip = Set(ip.clone());
                }
                if let Some(dm) = body.duration_ms {
                    active.duration_ms = Set(Some(dm));
                }
                active
            },
        )
        .description("更新访问日志");

    let delete = Delete::<access_log::Entity, AccessLog>::new().description("删除访问日志");

    Group::new("access_log", "访问日志接口", "/access_log")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}

/// 智能体日志资源路由组，包含完整 CRUD（声明式 View）。
pub fn agent_log_group() -> Group<AppState> {
    let list = List::<agent_log::Entity, AgentLog>::new()
        .filters(vec!["conversation_id", "level"])
        .description("分页查询智能体日志");

    let detail = Detail::<agent_log::Entity, AgentLog>::new().description("查询单条智能体日志");

    let create =
        Create::<agent_log::Entity, CreateAgentLogRequest, AgentLog>::new(
            |_state, auth, body| {
                active_from_body_tenant!(
                    agent_log,
                    body,
                    auth,
                    { conversation_id, level, module, message }
                )
            },
        )
        .description("创建智能体日志");

    let update =
        Update::<agent_log::Entity, UpdateAgentLogRequest, AgentLog>::new(
            |model, _auth, body| {
                let mut active: agent_log::ActiveModel = model.into();
                if let Some(level) = &body.level {
                    active.level = Set(level.clone());
                }
                if let Some(module) = &body.module {
                    active.module = Set(module.clone());
                }
                if let Some(message) = &body.message {
                    active.message = Set(message.clone());
                }
                active
            },
        )
        .description("更新智能体日志");

    let delete = Delete::<agent_log::Entity, AgentLog>::new().description("删除智能体日志");

    Group::new("agent_log", "智能体日志接口", "/agent_log")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
