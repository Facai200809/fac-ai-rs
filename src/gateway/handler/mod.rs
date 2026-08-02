//! 请求处理器框架（handler framework）。
//!
//! 本目录只包含声明式路由框架的基础设施，不包含任何业务逻辑：
//! - [`endpoint`]：[`Endpoint`] / [`Req`] / [`NoBody`] / [`NoQuery`] / [`EndpointRegister`]
//! - [`namespace`]：OpenAPI 文档生成 + [`Namespace`] 命名空间
//! - [`view`]：声明式 CRUD View 生成器（配置即所得，自动处理软删/分页/转换）
//!
//! 业务模块位于 [`crate::gateway::business`]。

pub mod endpoint;
pub mod namespace;
pub mod view;

// 公共基础设施 re-export（对外保持 `crate::gateway::handler::Endpoint` 简洁路径）
pub use crate::gateway::handler::endpoint::{
    AppStateTrait, Endpoint, EndpointRegister, HandlerFn, NoBody, NoQuery, Req,
};
pub use crate::gateway::handler::namespace::{DocEntry, EndpointDoc, Namespace};
