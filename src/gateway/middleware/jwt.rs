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
///
/// ⚠️ 本文件承载认证**运行时行为**（`jwt_auth` 在 `AppState.jwt_secret` 为 `None` 时
/// fail-closed 一律 401，见 ADR-057 决策 6），其行为契约须同步 `spec/auth-contract.md`。
/// 因此**不得**在此文件再加 `selfcheck:ignore-contract`——豁免的理由（「仅可见性变更、
/// 运行时逻辑一字未动」）只在纯常量调整时成立。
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
///
/// `AppState.jwt_secret` 为 `None`（本进程不承载 JWT 通道，如 open 进程）时返回 `Err`
/// 而非 panic：它在 handler 中被调用，panic 会击穿 handler 变成 500。
pub fn issue_token(
    state: &AppState,
    user_id: i64,
    tenant_id: i64,
    username: &str,
    role: UserRole,
) -> anyhow::Result<String> {
    let secret = state
        .jwt_secret
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("本进程未配置 jwt-secret，无法签发 token"))?;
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
        &EncodingKey::from_secret(secret.as_bytes()),
    )?;
    Ok(token)
}

/// JWT 认证中间件（axum `from_fn` 风格）。
///
/// 应用到整个 Router：白名单路径放行，其余路径验签后注入 [`AuthUser`]。
///
/// **fail-closed**：`AppState.jwt_secret` 为 `None` 即一律 401（见函数内注释）。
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

    // 无密钥 ⇒ 本进程不承载 JWT 通道 ⇒ 一律拒绝（fail-closed）。
    // 这是 ADR-057 决策 6「保留 role_auth 作为误配兜底」的必需配套：
    // open 进程若因误配挂上了 jwt_auth，它拿不到密钥，只能全拒，而非用空密钥验签。
    // 语义上「本进程不提供 JWT 通道」等价于「一切 Bearer 凭据都无效」，故 401 而非 500
    //（500 会暗示「服务有故障、可重试」，误导排查方向）。
    let Some(secret) = state.jwt_secret.as_deref() else {
        return Err(StatusCode::UNAUTHORIZED);
    };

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
        &DecodingKey::from_secret(secret.as_bytes()),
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
