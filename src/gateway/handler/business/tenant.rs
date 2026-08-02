//! Tenant handler：租户资源的增删改查（声明式 View 框架）。
//!
//! Tenant 是根实体（无 tenant_id），Create 使用 `active_from_body!` 而非 tenant 版本。

// selfcheck:ignore-coverage

use sea_orm::Set;

use crate::gateway::handler::view::{active_from_body, Create, Delete, Detail, List, Update};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::system::tenant;
use crate::shared::schema::system::{CreateTenantRequest, Tenant, UpdateTenantRequest};

/// 租户资源路由组，包含完整 CRUD（声明式 View）。
pub fn group() -> Namespace<AppState> {
    let list = List::<tenant::Entity, Tenant>::new()
        .filters(vec!["status"])
        .description("分页查询租户列表");

    let detail = Detail::<tenant::Entity, Tenant>::new().description("查询单条租户");

    let create = Create::<tenant::Entity, CreateTenantRequest, Tenant>::new(
        |_state, _auth, body| active_from_body!(tenant, body, { name, status }),
    )
    .description("创建租户");

    let update =
        Update::<tenant::Entity, UpdateTenantRequest, Tenant>::new(|model, _auth, body| {
            let mut active: tenant::ActiveModel = model.into();
            if let Some(name) = &body.name {
                active.name = Set(name.clone());
            }
            if let Some(status) = &body.status {
                active.status = Set(status.clone());
            }
            active
        })
        .description("更新租户");

    let delete = Delete::<tenant::Entity, Tenant>::new().description("删除租户");

    Namespace::new("tenant", "租户管理接口", "/tenant")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
