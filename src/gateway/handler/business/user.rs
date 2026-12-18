//! User handler：用户资源的增删改查。
//!
//! 五个端点全部使用自定义 `Endpoint`，共用一份恒定过滤项（[`admin_scope_filters`]，
//! ADR-066 决策 1 / 2）：
//! - Create / Update 需要密码哈希（argon2，fallible），无法放入 View 的 `make_active` /
//!   `apply` 闭包；
//! - 全部端点**恒定过滤 `kind = platform`**（ADR-058 决策 3 / 10）——外部影子身份不参与
//!   管理端可见面，也不得被管理面改写或删除，否则影子身份会拿到管理角色（可命中
//!   `/media` 的管理员豁免，跨用户读产物）或被软删而与 `ext_user_identities` 的映射失配；
//! - **租户与管理员角色隔离**（ADR-066）：`TenantAdmin` 仅本租户可见可管，且管理对象
//!   仅限普通用户（`role = user`）——本租户的管理员账号对其不可见也不可管，
//!   管理员角色的授予/回收仅 `SuperAdmin` 可做；`SuperAdmin` 跨租户全量（行为不变）。

// selfcheck:ignore-coverage

use futures::future::BoxFuture;
use sea_orm::{EntityTrait, Set};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::gateway::AppState;
use crate::gateway::error::ApiError;
use crate::gateway::handler::{Endpoint, Namespace, NoBody, NoQuery, Req};
use crate::gateway::middleware::jwt::AuthUser;
use crate::shared::auth;
use crate::shared::db::reader::FilterBuilder;
use crate::shared::db::{operator, reader};
use crate::shared::models::system::user;
use crate::shared::schema::common::{
    FilterFunc, FilterItem, FilterValue, ListQuery, PaginatedResult, Pagination,
};
use crate::shared::schema::system::{CreateUserRequest, UpdateUserRequest, User, UserKind, UserRole};

/// 路径参数 `{id}` 提取结构。
#[derive(Deserialize)]
struct IdPath {
    id: i64,
}

/// `GET /user/list` 查询参数（管理端视图）。
///
/// `kind` 不在参数里：外部影子身份由 handler **恒定过滤**，不接受调用方覆盖。
#[derive(Debug, Deserialize, IntoParams)]
struct UserListQuery {
    /// 页码（从 1 开始，默认 1）
    #[serde(default)]
    pub page: Option<u64>,
    /// 每页数量（1-200，默认 20）
    #[serde(default)]
    pub per_page: Option<u64>,
    /// 按用户组过滤（雪花 ID 十进制字符串）
    #[serde(default)]
    pub group_id: Option<String>,
    /// 按状态过滤
    #[serde(default)]
    pub status: Option<String>,
}

/// 管理面用户的恒定过滤项（ADR-066 决策 1 / 2，全部端点单点共用）。
///
/// - 恒定过滤软删行与外部影子身份（`kind = platform`，ADR-058 决策 3 / 10）；
/// - `TenantAdmin`：恒定锁本租户（`tenant_id`），且管理对象仅限普通用户（`role = user`）
///   ——本租户的管理员账号对其不可见也不可管；
/// - `SuperAdmin`：无租户 / 角色限制（跨租户平台管理，行为不变）。
///
/// 过滤项由本函数组装，调用方只能在其后追加（如 list 的 query 参数白名单），
/// 无法覆盖恒定条件；`List` / `Detail` / `Update` / `Delete` 共用，保证
/// 「列表可见 = 按 ID 可见 = 可改可删」（ADR-059 决策 2 语义）。
/// `pub(crate)`：供 `src/test/unit/user_admin_scope.rs` 纯逻辑断言。
pub(crate) fn admin_scope_filters(auth: &AuthUser) -> Vec<FilterItem> {
    let mut filters = vec![
        FilterItem::is_null("deleted_at"),
        FilterItem::eq("kind", UserKind::Platform.to_db_str()),
    ];
    if auth.role != UserRole::SuperAdmin {
        // tenant_id 用 Int 直构（`FilterItem::eq` 走 ToString 会绑成 text，
        // 对 bigint 列运行时报类型不匹配）
        filters.push(FilterItem {
            field: "tenant_id".to_string(),
            func: FilterFunc::EQ,
            value: Some(FilterValue::Int(auth.tenant_id)),
        });
        filters.push(FilterItem::eq("role", UserRole::User.to_db_str()));
    }
    filters
}

/// 按 ID 查询单条用户（应用管理面作用域，不可见一律 404）。
async fn find_scoped_user(
    state: &AppState,
    auth: &AuthUser,
    id: i64,
) -> Result<user::Model, ApiError> {
    reader::one(
        &state.db,
        user::Entity::find_by_id(id).apply_filters(&admin_scope_filters(auth))?,
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("用户 {id} 不存在")))
}

/// 创建用户 handler（自定义，处理密码哈希）。
///
/// ADR-066 决策 2：`TenantAdmin` 创建的用户 `role` 恒置 `user`
/// （请求中的管理员角色值被忽略）——管理员角色的授予仅 `SuperAdmin` 可做；
/// 新用户恒落本人租户（ADR-016）。
fn create_user_handler(
    state: AppState,
    req: Req<CreateUserRequest, NoQuery>,
) -> BoxFuture<'static, Result<User, ApiError>> {
    Box::pin(async move {
        let body = req.body();
        let auth_user = req.auth()?;

        let role = if auth_user.role == UserRole::SuperAdmin {
            body.role
        } else {
            UserRole::User
        };

        let password_hash = auth::hash_password(&body.password)?;

        let active = user::ActiveModel {
            tenant_id: Set(auth_user.tenant_id),
            username: Set(body.username.clone()),
            password_hash: Set(password_hash),
            role: Set(role.to_db_str().to_string()),
            // 显式置 platform，不依赖 DB 默认值——避免将来某处漏设 kind 导致影子语义错位
            // （ADR-058 决策 2：管理面创建的身份一律是平台身份）
            kind: Set(UserKind::Platform.to_db_str().to_string()),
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

/// 分页查询用户列表（管理端视图）。
///
/// 过滤项由 [`admin_scope_filters`] 单点组装（软删 / 影子身份 / 租户与角色隔离），
/// query 参数（`group_id` / `status`）只能在其后追加，无法覆盖。
///
/// `GET /user/{id}`（Detail）与其同源，见 [`find_scoped_user`]。
async fn list_users_handler(
    state: AppState,
    req: Req<NoBody, UserListQuery>,
) -> Result<PaginatedResult<Vec<User>>, ApiError> {
    let auth = req.auth()?;
    let params = req.query();
    let pagination = Pagination::new(params.page.unwrap_or(1), params.per_page.unwrap_or(20));

    let mut filters = admin_scope_filters(&auth);
    if let Some(v) = &params.group_id {
        filters.push(FilterItem::eq_query("group_id", v));
    }
    if let Some(v) = &params.status {
        filters.push(FilterItem::eq_query("status", v));
    }

    let result = reader::list::<user::Entity>(
        &state.db,
        ListQuery {
            pagination,
            filters,
            order_by: vec![],
        },
    )
    .await?;

    Ok(PaginatedResult {
        items: result.items.into_iter().map(User::from).collect(),
        total: result.total,
        page: result.page,
        per_page: result.per_page,
        total_pages: result.total_pages,
    })
}

/// 查询单条用户 handler（自定义，作用域与 List 对齐，ADR-059 决策 2 / ADR-066）。
async fn get_user_handler(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<User, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    let model = find_scoped_user(&state, &auth, path.id).await?;
    Ok(User::from(model))
}

/// 更新用户 handler（自定义，处理密码哈希）。
///
/// ADR-066 决策 2：管理员角色（`tenant_admin` / `super_admin`）的授予与回收仅
/// `SuperAdmin` 可做——`TenantAdmin` 更新请求中的 `role` 值被忽略；目标用户本身
/// 也受 [`admin_scope_filters`] 约束（本租户普通用户之外一律 404）。
fn update_user_handler(
    state: AppState,
    req: Req<UpdateUserRequest, NoQuery>,
) -> BoxFuture<'static, Result<User, ApiError>> {
    Box::pin(async move {
        let body = req.body();
        let auth = req.auth()?;
        let path: IdPath = req.path()?;

        let model = find_scoped_user(&state, &auth, path.id).await?;

        let mut active: user::ActiveModel = model.into();
        if let Some(password) = &body.password {
            let password_hash = auth::hash_password(password)?;
            active.password_hash = Set(password_hash);
        }
        if auth.role == UserRole::SuperAdmin {
            if let Some(role) = body.role {
                active.role = Set(role.to_db_str().to_string());
            }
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

/// 删除用户 handler（自定义，作用域由 [`admin_scope_filters`] 单点组装）。
///
/// **影子身份不得被管理面删除**（ADR-058 决策 3）：`ext_user_identities` 的映射行不会被
/// 连带软删，若影子行被软删，`identity::resolve_or_create` 仍会命中映射行、再按
/// `deleted_at IS NULL` 找不到影子行 → 该外部身份此后**永久 500**；而映射行占着
/// `uk_ext_user_identities_app_external`，重新开户也不可能。故这里与「不存在」同码 404，
/// 拒绝任何 `kind = external` 行的删除。
///
/// 默认软删（与原声明式 `Delete` 行为一致），成功返回被删除用户的 DTO。
fn delete_user_handler(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> BoxFuture<'static, Result<User, ApiError>> {
    Box::pin(async move {
        let auth = req.auth()?;
        let path: IdPath = req.path()?;

        let model = find_scoped_user(&state, &auth, path.id).await?;

        let dto = User::from(model.clone());
        let active: user::ActiveModel = model.into();
        operator::soft_delete(&state.db, active).await?;
        Ok(dto)
    })
}

/// 用户资源路由组，包含完整 CRUD（全部自定义 Endpoint，共用 [`admin_scope_filters`]）。
///
/// 管理面接口（`role_auth` 的 `ADMIN_PATHS`），**租户内跨用户管理视图**：
/// `TenantAdmin` 仅本租户可见可管且仅普通用户，`SuperAdmin` 跨租户全量（ADR-066）。
/// 不按 `user_id` 过滤（跨用户管理是管理面的语义本身）。
pub fn group() -> Namespace<AppState> {
    // List 使用自定义 Endpoint（过滤项单点组装：软删 / 影子身份 / 租户与角色隔离）
    let list = Endpoint::new("/list", "GET", "分页查询用户列表", |s, r| {
        Box::pin(list_users_handler(s, r))
    });

    // Detail 与 List 同源（ADR-059 决策 2：列表可见 = 详情可见）
    let detail = Endpoint::new("/{id}", "GET", "查询单条用户", |s, r| {
        Box::pin(get_user_handler(s, r))
    });

    // Create / Update / Delete 使用自定义 Endpoint（密码哈希 + 作用域单点组装）
    let create = Endpoint::new("/create", "POST", "创建用户", create_user_handler);
    let update = Endpoint::new("/{id}", "PUT", "更新用户", update_user_handler);
    let delete = Endpoint::new("/{id}", "DELETE", "删除用户", delete_user_handler);

    Namespace::new("user", "用户管理接口", "/user")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}
