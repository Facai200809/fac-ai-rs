//! User handler：用户资源的增删改查。
//!
//! Create / Update / Delete 使用自定义 `Endpoint`（而非声明式 View）：
//! - Create / Update 需要密码哈希（argon2，fallible），无法放入 View 的 `make_active` /
//!   `apply` 闭包；
//! - List / Update / Delete 必须**恒定过滤 `kind = platform`**（ADR-058 决策 3 / 10）——
//!   外部影子身份不参与管理端可见面（列表），也不得被管理面改写或删除（写路径），
//!   否则影子身份会拿到管理角色（可命中 `/media` 的管理员豁免，跨用户读产物）或被软删
//!   而与 `ext_user_identities` 的映射失配。View 的 `filters` 语义是「允许透传的白名单
//!   字段」、`Resource` 的作用域只表达「跟随当前身份」，都表达不了「恒定等于某常量」，
//!   故这三处不用 View。
//! Detail 使用声明式 View 框架且**不过滤 `kind`**：按 ID 查看影子行是管理排查所需
//! （ADR-058 决策 10 只要求列表默认隐藏）。

// selfcheck:ignore-coverage

use futures::future::BoxFuture;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::gateway::AppState;
use crate::gateway::error::ApiError;
use crate::gateway::handler::view::Resource;
use crate::gateway::handler::{Endpoint, Namespace, NoBody, NoQuery, Req};
use crate::shared::auth;
use crate::shared::db::{operator, reader};
use crate::shared::models::system::user;
use crate::shared::schema::common::{FilterItem, ListQuery, PaginatedResult, Pagination};
use crate::shared::schema::system::{CreateUserRequest, UpdateUserRequest, User, UserKind};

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
/// **MUST** 过滤 `kind = platform`（ADR-058 决策 10）：外部影子身份若被列进管理端用户
/// 列表，会污染管理视图，且管理员无从分辨哪些是真实平台账号。
/// 这是「记得做」的约束而非机制保证（ADR-058 负面后果 5），故在本 handler 就地强制——
/// 过滤项由本函数组装，查询参数无法覆盖。
///
/// `GET /user/{id}`（Detail）**不过滤** `kind`：ADR-058 只要求列表默认隐藏，
/// 管理面仍需能按 ID 查看影子行以排查问题。
async fn list_users_handler(
    state: AppState,
    req: Req<NoBody, UserListQuery>,
) -> Result<PaginatedResult<Vec<User>>, ApiError> {
    let _ = req.auth()?;
    let params = req.query();
    let pagination = Pagination::new(params.page.unwrap_or(1), params.per_page.unwrap_or(20));

    let mut filters = vec![
        FilterItem::is_null("deleted_at"),
        // 恒定隐藏外部影子身份：白名单字段与 query 参数都在其后追加，无法覆盖本条件
        FilterItem::eq("kind", UserKind::Platform.to_db_str()),
    ];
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
                .filter(user::Column::DeletedAt.is_null())
                // 外部影子身份不接受管理面改写（ADR-058 决策 3：外部身份恒 role = user）：
                // 影子行被改成 tenant_admin / super_admin 后会命中 /media 的同租户管理员豁免，
                // 从而跨用户读取本租户全部产物（ADR-058 负面后果 1 明示的越权路径）。
                // 与「不存在」同码 404，不泄露「该 ID 是外部身份」。
                .filter(user::Column::Kind.eq(UserKind::Platform.to_db_str())),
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

/// 删除用户 handler（自定义，恒定过滤 `kind = platform`）。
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
        let path: IdPath = req.path()?;
        let _ = req.auth()?;

        let model = reader::one(
            &state.db,
            user::Entity::find_by_id(path.id)
                .filter(user::Column::DeletedAt.is_null())
                // 外部影子身份不参与管理面删除（理由见本函数 doc）
                .filter(user::Column::Kind.eq(UserKind::Platform.to_db_str())),
        )
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("用户 {} 不存在", path.id)))?;

        let dto = User::from(model.clone());
        let active: user::ActiveModel = model.into();
        operator::soft_delete(&state.db, active).await?;
        Ok(dto)
    })
}

/// 用户资源路由组，包含完整 CRUD。
///
/// **显式声明「无归属作用域」**（ADR-059 决策 4，不是遗漏）：`/user` 是管理面接口
/// （`role_auth` 的 `ADMIN_PATHS`），用户列表本就是**租户内的跨用户管理视图**，
/// 按 `user_id` 过滤会破坏管理功能。
pub fn group() -> Namespace<AppState> {
    let res = Resource::unscoped();

    // List 使用自定义 Endpoint（恒定过滤 kind = platform，ADR-058 决策 10）
    let list = Endpoint::new("/list", "GET", "分页查询用户列表", |s, r| {
        Box::pin(list_users_handler(s, r))
    });

    let detail = res
        .detail::<user::Entity, User>()
        .description("查询单条用户");

    // Create / Update / Delete 使用自定义 Endpoint（密码哈希 + 恒定 kind 过滤）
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
