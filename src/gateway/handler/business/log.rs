//! Log handler：访问日志与智能体日志的只读查询接口。
//!
//! 日志类资源为只读（仅 List + Detail），不支持 Create / Update / Delete。
//! 拆为两个 `pub fn` 区分：
//! - [`access`]：访问日志（`/access-log`）
//! - [`agent`]：智能体日志（`/agent-log`）

// selfcheck:ignore-coverage

use crate::gateway::handler::view::{Detail, List};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::system::{access_log, agent_log};
use crate::shared::schema::system::{AccessLog, AgentLog};

/// 访问日志资源路由组，仅包含 List + Detail（只读）。
pub fn access() -> Namespace<AppState> {
    let list = List::<access_log::Entity, AccessLog>::new()
        .filters(vec!["user_id", "method", "path"])
        .description("分页查询访问日志");

    let detail = Detail::<access_log::Entity, AccessLog>::new().description("查询单条访问日志");

    Namespace::new("access-log", "访问日志接口", "/access-log")
        .endpoint(list)
        .endpoint(detail)
}

/// 智能体日志资源路由组，仅包含 List + Detail（只读）。
pub fn agent() -> Namespace<AppState> {
    let list = List::<agent_log::Entity, AgentLog>::new()
        .filters(vec!["conversation_id", "level"])
        .description("分页查询智能体日志");

    let detail = Detail::<agent_log::Entity, AgentLog>::new().description("查询单条智能体日志");

    Namespace::new("agent-log", "智能体日志接口", "/agent-log")
        .endpoint(list)
        .endpoint(detail)
}
