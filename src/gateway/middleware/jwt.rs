//! JWT 认证中间件。
//!
//! ## 职责
//!
//! 1. 拦截所有进入 gateway 的请求
//! 2. 命中 [`PUBLIC_PATHS`] 白名单的路径直接放行（登录 / 健康检查等）
//! 3. 其余路径从 `Authorization: Bearer <token>` 提取 JWT 并验签
//! 4. 验签成功：把 [`AuthUser`] 注入请求扩展（request extensions），
//!    由声明式 [`Endpoint`](crate::gateway::handler::Endpoint) 框架透传进 [`Req`](crate::gateway::handler::Req)，
//!    handler 通过 `req.auth()` 获取当前用户
//! 5. 验签失败（缺 token / 过期 / 篡改）：直接返回 401
//!
//! ## 为什么用「请求扩展」而不是 AppState
//!
//! `AppState` 经 `router.with_state()` 注入一次，所有并发请求共享同一份。
//! 「当前登录用户」是每请求数据，放共享 State 会串号，因此只能走请求扩展。

use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};

use crate::gateway::AppState;
use crate::shared::models::base;
use crate::shared::schema::system::UserRole;

/// 公开路径白名单（无需 JWT 即可访问）。
///
/// 使用路径前缀匹配，便于覆盖同一模块下的多个公开端点（如 `/auth/login`、`/auth/register`）。
/// `pub(crate)`：供 `spec_auth::annotate_auth` 读取（仅可见性变更，运行时行为不变）。
// selfcheck:ignore-contract
// 本次变更仅为常量可见性（const → pub(crate)），运行时判定逻辑一字未动，行为契约无变化
pub(crate) const PUBLIC_PATHS: &[&str] = &[
    "/auth/login",
    "/auth/register",
    "/health",
    "/swagger-ui",
    "/api-docs",
];

/// JWT Claims。
///
/// `exp` 为 UTC 过期时间戳（秒），由 [`issue_token`] 计算并写入。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    /// 用户 ID
    pub user_id: i64,
    /// 租户 ID
    pub tenant_id: i64,
    /// 用户名
    pub username: String,
    /// 用户角色
    pub role: UserRole,
    /// 过期时间（UTC 秒级时间戳）
    pub exp: usize,
}

/// 已认证用户身份。
///
/// 由中间件从 JWT 解析后注入请求扩展，handler 通过 `req.auth()` 获取。
/// 只保留业务必需字段，不携带敏感信息。
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user_id: i64,
    pub tenant_id: i64,
    pub username: String,
    pub role: UserRole,
}

/// 签发 JWT。
///
/// 根据 AppState 中的密钥和有效期（`jwt-exp-hours`）生成 token，
/// 主要由 `/auth/login` 调用。
pub fn issue_token(
    state: &AppState,
    user_id: i64,
    tenant_id: i64,
    username: &str,
    role: UserRole,
) -> anyhow::Result<String> {
    let exp = (base::now_millis() / 1000) as usize
        + (state.jwt_exp_hours as usize) * 3600;
    let claims = Claims {
        user_id,
        tenant_id,
        username: username.to_string(),
        role,
        exp,
};
    let token = encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(state.jwt_secret.as_bytes()),
    )?;
    Ok(token)
}

/// JWT 认证中间件（axum `from_fn` 风格）。
///
/// 应用到整个 Router：白名单路径放行，其余路径验签后注入 [`AuthUser`]。
pub async fn jwt_auth(
    State(state): State<AppState>,
    mut req: Request<axum::body::Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    let path = req.uri().path();

    // 白名单路径直接放行
    if PUBLIC_PATHS.iter().any(|p| path.starts_with(p)) {
        return Ok(next.run(req).await);
    }

    // 提取 Bearer token
    let token = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").map(|t| t.trim()))
        .ok_or(StatusCode::UNAUTHORIZED)?;

    // 验签
    let token_data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(state.jwt_secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| StatusCode::UNAUTHORIZED)?;

    // 注入 AuthUser 到请求扩展，供 Endpoint 框架透传
    let auth_user = AuthUser {
        user_id: token_data.claims.user_id,
        tenant_id: token_data.claims.tenant_id,
        username: token_data.claims.username,
        role: token_data.claims.role,
    };
    req.extensions_mut().insert(auth_user);

    Ok(next.run(req).await)
}
