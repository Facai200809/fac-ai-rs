//! 请求处理器（handler）。
//!
//! 包含两部分：
//! - 框架基础设施：[`endpoint`] / [`namespace`] / [`view`]
//! - 业务处理器：[`business`]（按 RESTful 资源拆分的 CRUD handler）
//!
//! ## 框架层
//!
//! - [`endpoint`]：[`Endpoint`] / [`Req`] / [`NoBody`] / [`NoQuery`] / [`EndpointRegister`]
//! - [`namespace`]：OpenAPI 文档生成 + [`Namespace`] 命名空间
//! - [`view`]：声明式 CRUD View 生成器（配置即所得，自动处理软删/分页/转换）
//!
//! ## 业务层
//!
//! 参见 [`business`]：各资源的 CRUD handler 实现。

pub mod business;
pub mod endpoint;
pub mod namespace;
pub mod view;

// 公共基础设施 re-export（对外保持 `crate::gateway::handler::Endpoint` 简洁路径）
pub use crate::gateway::handler::endpoint::{
    AppStateTrait, Endpoint, EndpointRegister, HandlerFn, NoBody, NoQuery, Req,
};
pub use crate::gateway::handler::namespace::{DocEntry, EndpointDoc, Namespace};
// 作用域声明与资源级组合器（ADR-059）：各资源经 `Resource` 单点声明归属作用域，
// 由 List / Detail / Update / Delete 共用
pub use crate::gateway::handler::view::{AuthScope, AuthScopes, Resource};
