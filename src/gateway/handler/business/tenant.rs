//! Tenant handler：租户资源的增删改查（声明式 View 框架）。
//!
//! Tenant 是根实体（无 tenant_id），Create 使用 `active_from_body!` 而非 tenant 版本。

// selfcheck:ignore-coverage

use futures::future::BoxFuture;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::gateway::error::ApiError;
use crate::gateway::handler::view::{active_from_body, Create, Resource};
use crate::gateway::handler::{Endpoint, Namespace, NoQuery, Req};
use crate::gateway::AppState;
use crate::shared::db::{operator, reader};
use crate::shared::models::system::{tenant, user};
use crate::shared::schema::system::{
    CreateTenantRequest, RebindUserRequest, Tenant, UpdateTenantRequest, User,
};

/// 变更用户租户绑定 handler（自定义，仅超级管理员）。
///
/// 校验目标用户与目标租户均存在后，仅更新 `tenant_id`，不改角色等其它字段。
/// 该接口挂在 `/tenant` 命名空间下，天然落入 `SUPER_ADMIN_PATHS` 权限范围。
fn rebind_user_handler(
    state: AppState,
    req: Req<RebindUserRequest, NoQuery>,
) -> BoxFuture<'static, Result<User, ApiError>> {
    Box::pin(async move {
        let body = req.body();

        // 雪花 ID 字符串 → i64（前端 JS 精度限制，字段收 string，见 ADR-015）
        let user_id = body
            .user_id
            .parse::<i64>()
            .map_err(|_| ApiError::Validation(format!("user_id 非法：{}", body.user_id)))?;
        let tenant_id = body
            .tenant_id
            .parse::<i64>()
            .map_err(|_| ApiError::Validation(format!("tenant_id 非法：{}", body.tenant_id)))?;

        // 校验目标用户存在（含软删过滤）
        let user_model = reader::one(
            &state.db,
            user::Entity::find()
                .filter(user::Column::Id.eq(user_id))
                .filter(user::Column::DeletedAt.is_null()),
        )
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("用户 {} 不存在", user_id)))?;

        // 校验目标租户存在，避免产生悬空的 tenant_id
        reader::one(
            &state.db,
            tenant::Entity::find_by_id(tenant_id)
                .filter(tenant::Column::DeletedAt.is_null()),
        )
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("租户 {} 不存在", tenant_id)))?;

        // 仅变更租户绑定
        let mut active: user::ActiveModel = user_model.into();
        active.tenant_id = Set(tenant_id);

        let model = operator::update(&state.db, active).await?;
        Ok(User::from(model))
    })
}

/// 租户资源路由组，包含完整 CRUD（声明式 View）+ 跨租户平台操作。
///
/// **显式声明「无归属作用域」**（ADR-059 决策 4）：`/tenant` 有**结构性理由**——
/// `sys_tenants` 是全仓唯一非多租户表（`entity_base!`，**无 `tenant_id` 列**），
/// 加租户作用域在物理上不成立；且该资源已由 `role_auth` 的 `SUPER_ADMIN_PATHS`
/// 限定为超管接口。
pub fn group() -> Namespace<AppState> {
    let res = Resource::unscoped();

    let list = res
        .list::<tenant::Entity, Tenant>()
        .filters(vec!["status"])
        .description("分页查询租户列表（不含归属作用域）");

    let detail = res
        .detail::<tenant::Entity, Tenant>()
        .description("查询单条租户");

    let create = Create::<tenant::Entity, CreateTenantRequest, Tenant>::new(
        |_state, _auth, body| active_from_body!(tenant, body, { name, status }),
    )
    .description("创建租户");

    let update = res
        .update::<tenant::Entity, UpdateTenantRequest, Tenant>(|model, _auth, body| {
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

    let delete = res
        .delete::<tenant::Entity, Tenant>()
        .description("删除租户");

    let rebind_user =
        Endpoint::new("/rebind-user", "POST", "变更用户租户绑定（仅超级管理员）", rebind_user_handler);

    Namespace::new("tenant", "租户管理接口", "/tenant")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
        .endpoint(rebind_user)
}
