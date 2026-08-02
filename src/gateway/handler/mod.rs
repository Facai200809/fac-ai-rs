//! 请求处理器（handler）。
//
//! 按 RESTful 资源拆分子模块，如 `tenant.rs` / `user.rs` / `conversation.rs` 等。
//! handler 只做请求解析 → 调用 service → 构造响应，不含业务逻辑。
//
//! ## 声明式框架
//
//! 基础设施拆为两个子模块（`ApiError` 已上提到 [`crate::gateway::error`]）：
//! - [`endpoint`]：[`Endpoint`] / [`Req`] / [`NoBody`] / [`NoQuery`] / [`EndpointRegister`]
//! - [`namespace`]：OpenAPI 文档生成 + [`Namespace`] 命名空间
//
//! ## 示例
//
//! 参见 [`message`]：以 Message 为资源的创建 + 列表查询示例（声明式框架）。
//! 参见 [`example`]：以 Tenant 为资源的完整 CRUD（`#[utoipa::path]` 注解模式）。
//! 参见 [`view`]：声明式 CRUD View 生成器（配置即所得，自动处理软删/分页/转换）。

pub mod auth;
pub mod conversation;
pub mod endpoint;
pub mod group_mgr;
pub mod log;
pub mod memory;
pub mod message;
pub mod namespace;
pub mod role;
pub mod tenant;
pub mod user;
pub mod view;

// 公共基础设施 re-export（对外保持 `crate::gateway::handler::Endpoint` 简洁路径）
pub use crate::gateway::handler::endpoint::{
    AppStateTrait, Endpoint, EndpointRegister, HandlerFn, NoBody, NoQuery, Req,
};
pub use crate::gateway::handler::namespace::{DocEntry, EndpointDoc, Namespace};
