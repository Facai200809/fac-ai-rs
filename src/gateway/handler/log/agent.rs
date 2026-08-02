//! Agent log handler：智能体日志的只读查询（声明式 View 框架）。

use crate::gateway::handler::view::{Detail, List};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::system::agent_log;
use crate::shared::schema::system::AgentLog;

/// 智能体日志资源路由组，仅包含 List + Detail（只读）。
pub fn group() -> Namespace<AppState> {
    let list = List::<agent_log::Entity, AgentLog>::new()
        .filters(vec!["conversation_id", "level"])
        .description("分页查询智能体日志");

    let detail = Detail::<agent_log::Entity, AgentLog>::new().description("查询单条智能体日志");

    Namespace::new("agent-log", "智能体日志接口", "/agent-log")
        .endpoint(list)
        .endpoint(detail)
}
