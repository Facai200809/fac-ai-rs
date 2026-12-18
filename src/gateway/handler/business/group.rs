//! Group（用户组）handler：用户组资源的增删改查（声明式 View 框架）。

// selfcheck:ignore-coverage

use sea_orm::Set;

use crate::gateway::handler::view::{active_from_body_tenant, AuthScopes, Create, Resource};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::system::group;
use crate::shared::schema::system::{
    CreateGroupRequest, Group as GroupDto, UpdateGroupRequest,
};

/// 用户组资源路由组，包含完整 CRUD（声明式 View）。
///
/// 管理面资源，**租户内跨用户管理视图**（`role_auth` 的 `ADMIN_PATHS`）：
/// 按 `AuthScopes::tenant_unless_super` 隔离——`TenantAdmin` 仅本租户可见可管，
/// `SuperAdmin` 跨租户全量（ADR-066 决策 1 / 3）。
pub fn group() -> Namespace<AppState> {
    let res = Resource::scoped(AuthScopes::tenant_unless_super("tenant_id"));

    let list = res
        .list::<group::Entity, GroupDto>()
        .description("分页查询用户组列表");

    let detail = res
        .detail::<group::Entity, GroupDto>()
        .description("查询单条用户组");

    let create =
        Create::<group::Entity, CreateGroupRequest, GroupDto>::new(|_state, auth, body| {
            active_from_body_tenant!(group, body, auth, { name, description })
        })
        .description("创建用户组");

    let update = res
        .update::<group::Entity, UpdateGroupRequest, GroupDto>(|model, _auth, body| {
            let mut active: group::ActiveModel = model.into();
            if let Some(name) = &body.name {
                active.name = Set(name.clone());
            }
            if let Some(desc) = &body.description {
                active.description = Set(Some(desc.clone()));
            }
            active
        })
        .description("更新用户组");

    let delete = res
        .delete::<group::Entity, GroupDto>()
        .description("删除用户组");

    Namespace::new("group", "用户组管理接口", "/group")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
