//! Access log handler：访问日志的只读查询（声明式 View 框架）。

use crate::gateway::handler::view::{Detail, List};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::system::access_log;
use crate::shared::schema::system::AccessLog;

/// 访问日志资源路由组，仅包含 List + Detail（只读）。
pub fn group() -> Namespace<AppState> {
    let list = List::<access_log::Entity, AccessLog>::new()
        .filters(vec!["user_id", "method", "path"])
        .description("分页查询访问日志");

    let detail = Detail::<access_log::Entity, AccessLog>::new().description("查询单条访问日志");

    Namespace::new("access-log", "访问日志接口", "/access-log")
        .endpoint(list)
        .endpoint(detail)
}
