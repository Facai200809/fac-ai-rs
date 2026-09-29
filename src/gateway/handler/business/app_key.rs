//! 租户 key 管理（ADR-057 决策 13 / 14 / 16）。
//!
//! 语义是**按租户签发**：`TenantAdmin` 仅可为自己租户签发，`SuperAdmin` 可为任意租户签发。
//! 该 Namespace **MUST 登记进 `ADMIN_PATHS`**（决策 13）——`role_auth` 是「默认放行」的
//! 白名单机制，未登记的路径对所有已登录用户放行，漏登记的后果不是「租户管理员用不了」，
//! 而是**任何登录用户都能给自己签发租户 key**。
//!
//! ## 两层权限表达，缺一不可（ADR-057 理由 8）
//!
//! - 路径层（`ADMIN_PATHS`）回答「谁能进这个接口」
//! - handler 层回答「能对哪些租户操作」
//!
//! 单靠路径层无法表达「租户管理员限本租户」；单靠 handler 层等于把接口开放给所有登录用户。
//!
//! ## 为什么路径叫 `/app-key` 而不是 `/tenant-key`
//!
//! `ADMIN_PATHS` / `SUPER_ADMIN_PATHS` 都是**前缀匹配**（`starts_with`），而
//! `SUPER_ADMIN_PATHS` 含 `"/tenant"`（租户管理，超管专属）。`/tenant-key` 会被超管名单
//! 先吃掉，结果是「租户管理员无法为自己签发 key」——恰好违背决策 13 的核心意图。
//! 这个坑特别隐蔽：它不会报错，只是静默地要求超管。
//!
//! ## 列表端点为什么用自定义 handler 而非 `Resource::list`
//!
//! 租户过滤条件依赖 `auth.role`（超管不加租户条件、租户管理员强制加），而 `View` 的作用域
//! 是**无条件**的（ADR-059 决策 3 明确「不因角色豁免」）。用
//! `Resource::scoped(AuthScopes::tenant("tenant_id"))` 会把超管也锁在自己租户里，
//! 破坏决策 13 的「超管可为任意租户签发/查看」。**scope 管数据隔离，角色管管理广度，两者不混。**
//!
//! ## secret 的生命周期（决策 14）
//!
//! 明文 `secret` **只在本模块的签发响应中出现一次**，既不落库（只存 SHA-256）也不落日志。

// selfcheck:ignore-coverage
// handler 层：请求解析 + DB 调用 + DTO 组装，需活体 DB 与请求构造；
// 可测纯逻辑（租户归属判定 / DTO 不泄露 secret）已抽到 src/test/unit/app_key.rs

use futures::future::BoxFuture;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};
use serde::Deserialize;

use crate::gateway::AppState;
use crate::gateway::error::ApiError;
use crate::gateway::handler::{Endpoint, Namespace, NoBody, NoQuery, Req};
use crate::gateway::key;
use crate::gateway::middleware::jwt::AuthUser;
use crate::shared::db::{operator, reader};
use crate::shared::models::system::tenant_key;
use crate::shared::schema::common::{
    FilterFunc, FilterItem, FilterValue, ListQuery, OrderBy, PaginatedResult, Pagination,
};
use crate::shared::schema::system::{
    AppKey, AppKeyCreated, AppKeyListQuery, CreateAppKeyRequest, KeyStatus, UserRole,
};

/// 路径参数 `{id}` 提取结构。
#[derive(Deserialize)]
struct IdPath {
    id: i64,
}

/// 解析签发目标租户（决策 13 的两层权限中「handler 层」的落地，抽纯函数便于单测）。
///
/// - `SuperAdmin`：可指定任意租户；省略时默认自己所属租户
/// - `TenantAdmin`：只能自己租户；显式指定他人租户 → **403**（越权 MUST 被拒绝）
/// - `User`：403（`role_auth` 已在路径层挡住，这里是第二层防御，避免白名单被误改后静默放行）
///
/// `pub(crate)`：`src/test/unit/app_key.rs` 直接断言三种角色的判定结果
/// （这是本模块唯一的纯决策逻辑，不需 DB）。
pub(crate) fn resolve_target_tenant(
    auth: &AuthUser,
    requested: Option<i64>,
) -> Result<i64, ApiError> {
    match auth.role {
        UserRole::SuperAdmin => Ok(requested.unwrap_or(auth.tenant_id)),
        UserRole::TenantAdmin => match requested {
            None => Ok(auth.tenant_id),
            Some(t) if t == auth.tenant_id => Ok(auth.tenant_id),
            Some(t) => Err(ApiError::Forbidden(format!(
                "租户管理员只能为本租户签发 key（目标租户 {t}）"
            ))),
        },
        UserRole::User => Err(ApiError::Forbidden("普通用户不可管理租户 key".into())),
    }
}

/// 校验复用的 `app_id` 确实已被本租户的某把 key 使用过（决策 16 的必然推论）。
///
/// 为什么必须校验而不是「允许任意值」：
/// - `app_id` 是 `ext_user_identities` 唯一键的组成部分（ADR-058 决策 4）。
///   轮换时若换了 `app_id`，外部用户的影子身份会**重新开户**，历史会话留在旧影子行下，
///   对外表现为「丢失全部历史」。故轮换必须复用 `app_id`。
/// - 而「允许任意值」等于允许自报 `app_id`（决策 16 正是禁止自报：会引入重复与冲突）。
///   限定为**已存在的值**同时满足两点：排除造新值，保住轮换路径。
async fn ensure_app_id_reusable(
    db: &sea_orm::DatabaseConnection,
    tenant_id: i64,
    app_id: &str,
) -> Result<(), ApiError> {
    let exists = reader::one(
        db,
        tenant_key::Entity::find()
            .filter(tenant_key::Column::TenantId.eq(tenant_id))
            .filter(tenant_key::Column::AppId.eq(app_id))
            .filter(tenant_key::Column::DeletedAt.is_null()),
    )
    .await?
    .is_some();

    if !exists {
        return Err(ApiError::Validation(format!(
            "app_id「{app_id}」在本租户下没有已签发的 key。复用 app_id 只用于轮换；\
             新接入方请不要传 app_id，由服务端生成（ADR-057 决策 16）"
        )));
    }
    Ok(())
}

/// 签发租户 key（决策 13 / 14 / 16）。
///
/// 响应是明文 `secret` 的**唯一一次**出现（决策 14）；此后不可找回，也没有原地重置接口。
fn create_app_key_handler(
    state: AppState,
    req: Req<CreateAppKeyRequest, NoQuery>,
) -> BoxFuture<'static, Result<AppKeyCreated, ApiError>> {
    Box::pin(async move {
        let auth = req.auth()?;
        let body = req.body();

        let target_tenant = resolve_target_tenant(auth, body.tenant_id.map(|x| x.0))?;

        // 生成材料（含新 app_id）；请求指定 app_id 时走轮换路径
        let mut generated = key::generate()?;
        if let Some(app_id) = &body.app_id {
            let app_id = app_id.trim().to_string();
            ensure_app_id_reusable(&state.db, target_tenant, &app_id).await?;
            generated.app_id = app_id;
        }

        let active = tenant_key::ActiveModel {
            tenant_id: Set(target_tenant),
            key_id: Set(generated.key_id.clone()),
            secret_hash: Set(generated.secret_hash.clone()),
            app_id: Set(generated.app_id.clone()),
            status: Set(KeyStatus::Active.to_db_str().to_string()),
            expires_at: Set(body.expires_at),
            name: Set(body.name.clone()),
            ..Default::default()
        };
        let model = operator::insert(&state.db, active).await?;

        // 签发审计（ADR-057 负面后果 7）：载体为结构化日志、不落 DB（README 偏差表 #2）。
        // `sys_tenant_keys` 自身的 status + 时间戳构成 key 生命周期留痕，操作者信息由日志承担。
        // ⚠️ 本行 MUST NOT 出现 secret——这是本模块唯一必须逐字核对的点。
        tracing::info!(
            operator_user_id = auth.user_id,
            operator_tenant_id = auth.tenant_id,
            target_tenant_id = model.tenant_id,
            key_id = %model.key_id,
            app_id = %model.app_id,
            name = ?model.name,
            expires_at = ?model.expires_at,
            "签发租户 key"
        );

        Ok(AppKeyCreated {
            id: model.id.into(),
            tenant_id: model.tenant_id.into(),
            key_id: model.key_id,
            secret: generated.secret,
            app_id: model.app_id,
            status: KeyStatus::from_db_str(&model.status),
            name: model.name,
            expires_at: model.expires_at,
            created_at: model.created_at,
        })
    })
}

/// 分页查询租户 key（**不含** `secret` / `secret_hash`，见 [`AppKey`] 的字段清单）。
///
/// 租户过滤按角色：`TenantAdmin` 强制本租户，`SuperAdmin` 不加租户条件（可为任意租户查看）。
fn list_app_keys_handler(
    state: AppState,
    req: Req<NoBody, AppKeyListQuery>,
) -> BoxFuture<'static, Result<PaginatedResult<Vec<AppKey>>, ApiError>> {
    Box::pin(async move {
        let auth = req.auth()?;
        let params = req.query();
        let pagination = Pagination::new(params.page.unwrap_or(1), params.per_page.unwrap_or(20));

        let mut filters = vec![FilterItem::is_null("deleted_at")];
        if auth.role != UserRole::SuperAdmin {
            // 数值列必须用 `FilterValue::Int`：`FilterItem::eq` 会把值绑定为 text 参数，
            // 对 bigint 列触发 PostgreSQL `operator does not exist: bigint = text`
            filters.push(FilterItem {
                field: "tenant_id".to_string(),
                func: FilterFunc::EQ,
                value: Some(FilterValue::Int(auth.tenant_id)),
            });
        }
        if let Some(v) = &params.app_id {
            filters.push(FilterItem::eq("app_id", v));
        }
        if let Some(v) = &params.status {
            filters.push(FilterItem::eq_query("status", v));
        }

        let result = reader::list::<tenant_key::Entity>(
            &state.db,
            ListQuery {
                pagination,
                filters,
                order_by: vec![OrderBy::desc("created_at")],
            },
        )
        .await?;

        Ok(PaginatedResult {
            items: result.items.into_iter().map(AppKey::from).collect(),
            total: result.total,
            page: result.page,
            per_page: result.per_page,
            total_pages: result.total_pages,
        })
    })
}

/// 启用 / 禁用租户 key（决策 14：禁用是唯一的下线手段；本接口**不提供** DELETE）。
///
/// 定位时**同时**施加软删过滤与租户归属过滤——越权与不存在同码 404，
/// 不泄露「该 key 属于其他租户」这一事实。
fn set_key_status_handler(
    state: AppState,
    req: Req<NoBody, NoQuery>,
    target: KeyStatus,
) -> BoxFuture<'static, Result<AppKey, ApiError>> {
    Box::pin(async move {
        let auth = req.auth()?;
        let path: IdPath = req.path()?;

        let mut select = tenant_key::Entity::find_by_id(path.id)
            .filter(tenant_key::Column::DeletedAt.is_null());
        if auth.role != UserRole::SuperAdmin {
            select = select.filter(tenant_key::Column::TenantId.eq(auth.tenant_id));
        }

        let model = reader::one(&state.db, select)
            .await?
            .ok_or_else(|| ApiError::NotFound(format!("租户 key {} 不存在", path.id)))?;

        let mut active: tenant_key::ActiveModel = model.into();
        active.status = Set(target.to_db_str().to_string());
        let updated = operator::update(&state.db, active).await?;

        tracing::info!(
            operator_user_id = auth.user_id,
            target_tenant_id = updated.tenant_id,
            key_id = %updated.key_id,
            status = %target,
            "变更租户 key 状态"
        );

        Ok(AppKey::from(updated))
    })
}

/// 启用租户 key。
fn enable_app_key_handler(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> BoxFuture<'static, Result<AppKey, ApiError>> {
    set_key_status_handler(state, req, KeyStatus::Active)
}

/// 禁用租户 key。
fn disable_app_key_handler(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> BoxFuture<'static, Result<AppKey, ApiError>> {
    set_key_status_handler(state, req, KeyStatus::Disabled)
}

/// 租户 key 管理路由组（管理面）。
///
/// 端点清单：`POST /create`、`GET /list`、`PUT /{id}/enable`、`PUT /{id}/disable`。
///
/// **不提供 `DELETE`**（决策 14）：删除会切断「曾签发过哪些 key」的审计链；
/// 禁用已能让 key 立即失效（中间件判 status），是唯一的下线手段。
/// **不提供 detail**：列表已返回全部非敏感字段，单独 detail 无额外信息。
pub fn group() -> Namespace<AppState> {
    // 不使用声明式 View（理由见模块头：租户过滤依赖角色，而 View 的作用域是无条件的）
    let create = Endpoint::new(
        "/create",
        "POST",
        "签发租户 key（明文 secret 仅返回一次）",
        create_app_key_handler,
    );

    let list = Endpoint::new("/list", "GET", "分页查询租户 key（不含 secret）", list_app_keys_handler);

    let enable = Endpoint::new("/{id}/enable", "PUT", "启用租户 key", enable_app_key_handler);

    let disable = Endpoint::new(
        "/{id}/disable",
        "PUT",
        "禁用租户 key",
        disable_app_key_handler,
    );

    Namespace::new("app-key", "租户外部应用 key 管理", "/app-key")
        .endpoint(create)
        .endpoint(list)
        .endpoint(enable)
        .endpoint(disable)
}
