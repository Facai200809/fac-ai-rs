//! Log handler：访问日志与智能体日志的只读查询接口。
//!
//! 日志类资源为只读（仅 List + Detail），不支持 Create / Update / Delete。
//! 拆为两个 `pub fn` 区分：
//! - [`access`]：访问日志（`/access-log`）
//! - [`agent`]：智能体日志（`/agent-log`）

// selfcheck:ignore-coverage

use crate::gateway::handler::view::{AuthScopes, Resource};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::system::{access_log, agent_log};
use crate::shared::schema::system::{AccessLog, AgentLog};

/// 访问日志资源路由组，仅包含 List + Detail（只读）。
///
/// 审计只读视图，按操作者 / 路径等维度查询，语义上不是「本人名下资源」，不按
/// `user_id` 过滤；但**按租户隔离**——`TenantAdmin` 仅本租户日志可见，
/// `SuperAdmin` 跨租户全量（ADR-066 决策 1 / 3）。
pub fn access() -> Namespace<AppState> {
    let res = Resource::scoped(AuthScopes::tenant_unless_super("tenant_id"));

    let list = res
        .list::<access_log::Entity, AccessLog>()
        .filters(vec!["user_id", "method", "path"])
        .description("分页查询访问日志");

    let detail = res
        .detail::<access_log::Entity, AccessLog>()
        .description("查询单条访问日志");

    Namespace::new("access-log", "访问日志接口", "/access-log")
        .endpoint(list)
        .endpoint(detail)
}

/// 智能体日志资源路由组，仅包含 List + Detail（只读）。
///
/// 审计只读视图，租户隔离语义同访问日志（ADR-066 决策 1 / 3）。
pub fn agent() -> Namespace<AppState> {
    let res = Resource::scoped(AuthScopes::tenant_unless_super("tenant_id"));

    let list = res
        .list::<agent_log::Entity, AgentLog>()
        .filters(vec!["conversation_id", "level"])
        .description("分页查询智能体日志");

    let detail = res
        .detail::<agent_log::Entity, AgentLog>()
        .description("查询单条智能体日志");

    Namespace::new("agent-log", "智能体日志接口", "/agent-log")
        .endpoint(list)
        .endpoint(detail)
}
