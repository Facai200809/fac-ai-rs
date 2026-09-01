//! User handler：用户资源的增删改查。
//!
//! Create 和 Update 使用自定义 `Endpoint`（而非声明式 View），
//! 因为密码哈希（argon2）是 fallible 操作，无法放入 View 的 `make_active` / `apply` 闭包。
//! List / Detail / Delete 使用声明式 View 框架。

// selfcheck:ignore-coverage

use futures::future::BoxFuture;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};
use serde::Deserialize;

use crate::gateway::error::ApiError;
use crate::gateway::handler::view::{Delete, Detail, List};
use crate::gateway::handler::{Endpoint, Namespace, NoQuery, Req};
use crate::gateway::AppState;
use crate::shared::auth;
use crate::shared::db::{operator, reader};
use crate::shared::models::system::user;
use crate::shared::schema::system::{CreateUserRequest, UpdateUserRequest, User};

/// 路径参数 `{id}` 提取结构。
#[derive(Deserialize)]
struct IdPath {
    id: i64,
}

/// 创建用户 handler（自定义，处理密码哈希）。
fn create_user_handler(
    state: AppState,
    req: Req<CreateUserRequest, NoQuery>,
) -> BoxFuture<'static, Result<User, ApiError>> {
    Box::pin(async move {
        let body = req.body();
        let auth_user = req.auth()?;

        let password_hash = auth::hash_password(&body.password)?;

        let active = user::ActiveModel {
            tenant_id: Set(auth_user.tenant_id),
            username: Set(body.username.clone()),
            password_hash: Set(password_hash),
            role: Set(body.role.to_db_str().to_string()),
            email: Set(body.email.clone()),
            phone: Set(body.phone.clone()),
            display_name: Set(body.display_name.clone()),
            group_id: Set(body.group_id.map(Into::into)),
            status: Set(body.status.clone()),
            ..Default::default()
        };

        let model = operator::insert(&state.db, active).await?;
        Ok(User::from(model))
    })
}

/// 更新用户 handler（自定义，处理密码哈希）。
fn update_user_handler(
    state: AppState,
    req: Req<UpdateUserRequest, NoQuery>,
) -> BoxFuture<'static, Result<User, ApiError>> {
    Box::pin(async move {
        let body = req.body();
        let path: IdPath = req.path()?;

        let model = reader::one(
            &state.db,
            user::Entity::find_by_id(path.id)
                .filter(user::Column::DeletedAt.is_null()),
        )
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("用户 {} 不存在", path.id)))?;

        let mut active: user::ActiveModel = model.into();
        if let Some(password) = &body.password {
            let password_hash = auth::hash_password(password)?;
            active.password_hash = Set(password_hash);
        }
        if let Some(role) = body.role {
            active.role = Set(role.to_db_str().to_string());
        }
        if let Some(email) = &body.email {
            active.email = Set(Some(email.clone()));
        }
        if let Some(phone) = &body.phone {
            active.phone = Set(Some(phone.clone()));
        }
        if let Some(display_name) = &body.display_name {
            active.display_name = Set(Some(display_name.clone()));
        }
        if let Some(group_id) = body.group_id {
            active.group_id = Set(Some(group_id.0));
        }
        if let Some(status) = &body.status {
            active.status = Set(status.clone());
        }

        let model = operator::update(&state.db, active).await?;
        Ok(User::from(model))
    })
}

/// 用户资源路由组，包含完整 CRUD。
pub fn group() -> Namespace<AppState> {
    let list = List::<user::Entity, User>::new()
        .filters(vec!["group_id", "status"])
        .description("分页查询用户列表");

    let detail = Detail::<user::Entity, User>::new().description("查询单条用户");

    // Create / Update 使用自定义 Endpoint（密码哈希需要错误处理）
    let create = Endpoint::new("/create", "POST", "创建用户", create_user_handler);
    let update = Endpoint::new("/{id}", "PUT", "更新用户", update_user_handler);

    let delete = Delete::<user::Entity, User>::new().description("删除用户");

    Namespace::new("user", "用户管理接口", "/user")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
