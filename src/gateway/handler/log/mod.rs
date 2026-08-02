//! Log handler：访问日志与智能体日志的只读查询接口。
//!
//! 日志类资源为只读（仅 List + Detail），不支持 Create / Update / Delete。
//! 拆分为两个子模块：
//! - [`access`]：访问日志（`/access-log`）
//! - [`agent`]：智能体日志（`/agent-log`）

pub mod access;
pub mod agent;
