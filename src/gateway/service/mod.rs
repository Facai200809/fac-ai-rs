//! 业务服务层。
//!
//! handler 与 db 之间的业务编排：参数校验、事务组合、Entity ↔ DTO 转换等。
//! 按 业务域 拆分子模块，与 handler 分离，便于 worker 复用。

pub mod sse;
