//! 认证 handler：登录等。
//!
//! 登录流程：按用户名查询用户 → 显式拒绝外部影子身份 → argon2 校验密码 → 签发 JWT →
//! 返回 token 与用户信息。`/auth/login` 在 JWT 中间件的白名单中（公开访问）。
//!
//! ## 外部影子身份不可登录（ADR-058 决策 6）
//!
//! 影子账号的 `password_hash` 是哨兵值（非合法 PHC），密码校验必然失败；但那只是**隐式**
//! 保证。这里按 `kind` 显式拒绝，并把判定放在 `verify_password` **之前**——
//! 哨兵值会让 `verify_password` 返回 `Err`，经 `?` 会变成 500（既泄露「该用户存在」，
//! 状态码也错）。文案与状态码同「用户不存在 / 密码错误」，避免身份来源枚举。

// selfcheck:ignore-coverage

use futures::future::BoxFuture;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::gateway::AppState;
use crate::gateway::error::ApiError;
use crate::gateway::handler::{Endpoint, Namespace, NoBody, NoQuery, Req};
use crate::gateway::middleware::jwt;
use crate::shared::auth;
use crate::shared::db::reader;
use crate::shared::models::system::user;
use crate::shared::schema::system::{LoginRequest, LoginResponse, User, UserKind, UserRole};

/// 登录端点 handler。
///
/// 校验用户名密码后签发 JWT，返回 token 与用户信息。
/// 用户不存在或密码错误均返回 `401`，且文案相同，避免用户名枚举。
fn login_handler(
    state: AppState,
    req: Req<LoginRequest, NoQuery>,
) -> BoxFuture<'static, Result<LoginResponse, ApiError>> {
    Box::pin(async move {
        let body = req.body();

        // 按用户名查询（含软删过滤）
        let user_model = reader::one(
            &state.db,
            user::Entity::find()
                .filter(user::Column::Username.eq(&body.username))
                .filter(user::Column::DeletedAt.is_null()),
        )
        .await?
        .ok_or_else(|| ApiError::Unauthorized("用户名或密码错误".into()))?;

        // 外部影子身份显式拒绝（ADR-058 决策 6）：不依赖「哈希恰好不可校验」这一隐式保证。
        // 文案与「用户不存在 / 密码错误」完全一致，避免身份来源枚举。
        // 位置必须在 verify_password 之前——哨兵值不是合法 PHC，verify_password 会返回 Err，
        // 经 `?` 变成 500，既不安全也暴露「该用户存在」。
        if UserKind::from_db_str(&user_model.kind) == UserKind::External {
            return Err(ApiError::Unauthorized("用户名或密码错误".into()));
        }

        // 校验密码
        if !auth::verify_password(&body.password, &user_model.password_hash)? {
            return Err(ApiError::Unauthorized("用户名或密码错误".into()));
        }

        // 签发 JWT
        let token = jwt::issue_token(
            &state,
            user_model.id,
            user_model.tenant_id,
            &user_model.username,
            UserRole::from_db_str(&user_model.role),
        )?;

        Ok(LoginResponse {
            token,
            expires_in: state.jwt_exp_hours * 3600,
            user: User::from(user_model),
        })
    })
}

/// 登录用户信息端点 handler。
///
/// 从 JWT 中提取用户信息，返回用户详情。
/// 仅在登录后调用，路径为 `/auth/current`。

fn current_user_handler(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> BoxFuture<'static, Result<User, ApiError>> {
    Box::pin(async move {
        let user_auth = req.auth()?;
        // 根据用户ID查询用户详情
        let user_model = reader::one(
            &state.db,
            user::Entity::find()
                .filter(user::Column::Id.eq(user_auth.user_id))
                .filter(user::Column::DeletedAt.is_null()),
        )
        .await?
        .ok_or_else(|| ApiError::Unauthorized("用户不存在".into()))?;
        Ok(User::from(user_model))
    })
}

pub fn group() -> Namespace<AppState> {
    let login = Endpoint::new("/login", "POST", "登录：校验密码并签发 JWT", login_handler);
    let current_user = Endpoint::new("/current", "GET", "查询当前登录信息", current_user_handler);
    Namespace::new("auth", "认证接口", "/auth")
        .endpoint(login)
        .endpoint(current_user)
}
