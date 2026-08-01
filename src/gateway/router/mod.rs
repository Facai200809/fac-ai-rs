//! 路由注册。
//!
//! 集中定义 axum 路由表，将路径映射到 handler。
//! 中间件（认证 / 鉴权 / 日志）在此层通过 `Router::layer` 挂载。
//!
//! ## TODO
//!
//! - [ ] 定义路由树结构
//! - [ ] 挂载 middleware::auth 角色鉴权中间件
//! - [ ] 挂载 JWT 认证中间件

pub mod example;
