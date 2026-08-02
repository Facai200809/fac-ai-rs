//! Role handler：角色资源的增删改查（声明式 View 框架）。

use sea_orm::Set;

use crate::gateway::handler::view::{active_from_body_tenant, Create, Delete, Detail, List, Update};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::system::role;
use crate::shared::schema::system::{CreateRoleRequest, Role, UpdateRoleRequest};

/// 角色资源路由组，包含完整 CRUD（声明式 View）。
pub fn group() -> Namespace<AppState> {
    let list = List::<role::Entity, Role>::new().description("分页查询角色列表");

    let detail = Detail::<role::Entity, Role>::new().description("查询单条角色");

    let create =
        Create::<role::Entity, CreateRoleRequest, Role>::new(|_state, auth, body| {
            active_from_body_tenant!(role, body, auth, { name, description })
        })
        .description("创建角色");

    let update =
        Update::<role::Entity, UpdateRoleRequest, Role>::new(|model, _auth, body| {
            let mut active: role::ActiveModel = model.into();
            if let Some(name) = &body.name {
                active.name = Set(name.clone());
            }
            if let Some(desc) = &body.description {
                active.description = Set(Some(desc.clone()));
            }
            active
        })
        .description("更新角色");

    let delete = Delete::<role::Entity, Role>::new().description("删除角色");

    Namespace::new("role", "角色管理接口", "/role")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
