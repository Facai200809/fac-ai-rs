//! 角色鉴权中间件（TODO）。
//!
//! ## 设计目标
//!
//! 当前系统只有三个固定角色（超级管理员 / 租户管理员 / 普通用户），没有 RBAC 权限表。
//! 用一个**路径白名单**做粗粒度权限控制，避免在 handler 里散落 `role == "admin"` 硬编码。
//!
//! ## 机制
//!
//! ```ignore
//! // ADMIN_PATHS: 管理员专属路径前缀集合
//! const ADMIN_PATHS: &[&str] = &[
//!     "/api/admin/tenants",       // 租户管理
//!     "/api/admin/users",         // 用户管理
//!     "/api/admin/groups",        // 用户组管理
//!     "/api/admin/logs",          // 日志查看
//! ];
//!
//! // TENANT_ADMIN_PATHS: 租户管理员路径
//! const TENANT_ADMIN_PATHS: &[&str] = &[
//!     "/api/tenant/users",
//!     "/api/tenant/groups",
//! ];
//! ```
//!
//! 中间件逻辑：
//! 1. 从 JWT Claims 提取用户角色
//! 2. 检查请求路径是否命中对应角色的白名单
//! 3. 命中且角色不匹配 → 403 Forbidden
//! 4. 未命中任何白名单 → 默认放行（普通用户路由）
//!
//! ## 为什么这样设计
//!
//! - **零 handler 侵入**：handler 内部不关心角色，只处理业务逻辑
//! - **集中管控**：所有权限规则在一个文件内，一目了然
//! - **后期切换成本低**：引入 RBAC 时，只需把此中间件替换为基于 `role_permission` 表的
//!   细粒度鉴权，handler 层零改动
//!
//! ## TODO
//!
//! - [ ] 实现 `ADMIN_PATHS` / `TENANT_ADMIN_PATHS` 常量
//! - [ ] 实现 axum middleware function
//! - [ ] 与 JWT 认证中间件对接（依赖 Claims 中的 role 字段）
