//! Group（用户组）handler：用户组资源的增删改查（声明式 View 框架）。
//!
//! 文件名为 `group_mgr` 以避免与框架层 `handler/group.rs`（路由组基础设施）混淆。

use sea_orm::Set;

use crate::gateway::handler::view::{active_from_body_tenant, Create, Delete, Detail, List, Update};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::system::group;
use crate::shared::schema::system::{
    CreateGroupRequest, Group as GroupDto, UpdateGroupRequest,
};

/// 用户组资源路由组，包含完整 CRUD（声明式 View）。
pub fn group() -> Namespace<AppState> {
    let list = List::<group::Entity, GroupDto>::new().description("分页查询用户组列表");

    let detail = Detail::<group::Entity, GroupDto>::new().description("查询单条用户组");

    let create =
        Create::<group::Entity, CreateGroupRequest, GroupDto>::new(|_state, auth, body| {
            active_from_body_tenant!(group, body, auth, { name, description })
        })
        .description("创建用户组");

    let update =
        Update::<group::Entity, UpdateGroupRequest, GroupDto>::new(|model, _auth, body| {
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

    let delete = Delete::<group::Entity, GroupDto>::new().description("删除用户组");

    Namespace::new("group", "用户组管理接口", "/group")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
