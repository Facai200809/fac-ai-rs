//! Gateway 中间件集合。
//!
//! ## 当前实现
//!
//! - [`jwt`]：JWT 认证中间件（验签后将 [`jwt::AuthUser`] 注入请求扩展）
//! - [`auth`]：角色鉴权中间件（基于路径白名单的粗粒度权限控制）
//! - [`tenant_key`]：租户 key 认证中间件（开放通道的唯一认证入口，ADR-057）
//!
//! ## 两条认证通道的关系
//!
//! `jwt` 与 `tenant_key` **并列**，不叠加：内网面挂 `jwt`，开放面挂 `tenant_key`。
//! 两者的产物是同一份 [`jwt::AuthUser`]——下游 handler 无法也无需区分请求来自哪条通道。
//!
//! ## 未来扩展
//!
//! - 请求日志 / 访问日志中间件
//! - CORS 中间件
//! - 限流中间件

pub mod auth;
pub mod jwt;
pub mod tenant_key;
