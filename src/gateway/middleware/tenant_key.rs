//! 租户 key 认证中间件（ADR-057 决策 1 / 3）。
//!
//! 与 [`jwt_auth`](super::jwt::jwt_auth) **并列的第二条通道**：独立请求头、
//! 独立 Router 层（决策 3），不落进既有的全局 `jwt_auth` 层。
//!
//! 本中间件是「外部身份 → `AuthUser`」的**唯一转换点**：下游 handler 只看到一份普通
//! `AuthUser`，与 JWT 通道产出的完全同构——这是 ADR-058「业务层零改动」的落地点。
//! 也正因如此，本文件里 MUST NOT 出现任何「外部用户走另一套归属判定」的分支。
//!
//! ## 认证失败的统一语义（决策 1 / 负面后果）
//!
//! 开放面在公网。「key 不存在」「已禁用」「已过期」「secret 错误」**MUST NOT** 在状态码
//! 或响应体上可区分——否则攻击者可据此把「猜 key_id」变成可枚举（`key_id` 本身不是秘密，
//! 但它**是否已签发**是）。故四种情况一律 `401`、无响应体。
//!
//! 唯独 DB 故障返回 `500`：它是「服务不可用」而非「认证失败」，返回 401 会让运维
//! 在排查时把方向搞反（以为是凭据问题而反复换 key）。

use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::gateway::AppState;
use crate::gateway::error::ApiError;
use crate::gateway::identity;
use crate::gateway::key;
use crate::gateway::middleware::jwt::AuthUser;
use crate::shared::db::reader;
use crate::shared::models::base;
use crate::shared::models::system::tenant_key;
use crate::shared::schema::system::{KeyStatus, UserRole};

/// 开放通道认证中间件（axum `from_fn_with_state` 风格）。
///
/// ```text
/// 1. 取 X-Tenant-Key        → 缺失 / 非 UTF-8 / 结构非法 → 401
/// 2. 查 sys_tenant_keys     → 未命中 → 401（不区分「key 不存在」与「已禁用」）
/// 3. 状态与过期              → status != active 或已过期 → 401
/// 4. sha256(secret) 比对     → 不等 → 401（常量时间）
/// 5. 取 X-External-User-Id  → 缺失 / 规范化失败 → 401
/// 6. 取 X-External-User-Name（可选，作 display_name）
/// 7. identity::resolve_or_create(db, key.tenant_id, key.app_id, ...,
///                                state.external_auto_provision)
///                           → Err(Unauthorized) 若开户关闭且未开户
/// 8. 注入 AuthUser { user_id, tenant_id, username, role: User }
/// ```
pub async fn tenant_key_auth(
    State(state): State<AppState>,
    mut req: Request<axum::body::Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    // ── 1. 取头（先复制为 owned，之后需要 `&mut req` 写请求扩展）──
    let raw_key = required_header(&req, key::TENANT_KEY_HEADER)?;
    let (key_id, secret) =
        key::parse_tenant_key(&raw_key).ok_or(StatusCode::UNAUTHORIZED)?;
    let raw_external_id = required_header(&req, key::EXTERNAL_USER_ID_HEADER)?;
    let display_name = req
        .headers()
        .get(key::EXTERNAL_USER_NAME_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // ── 2. 查 key：只按 key_id + 软删过滤，状态语义留给 Rust 层 ──
    // 不把 `status = 'active'` 放进 WHERE：那会让「key 不存在」与「key 被禁用」在 SQL 层
    // 就合并，管理端将无法再列出禁用态的 key（决策 2 要求可查、可再启用）。
    let record = reader::one(
        &state.db,
        tenant_key::Entity::find()
            .filter(tenant_key::Column::KeyId.eq(key_id))
            .filter(tenant_key::Column::DeletedAt.is_null()),
    )
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "租户 key 查询失败");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    let Some(record) = record else {
        return Err(StatusCode::UNAUTHORIZED);
    };

    // ── 3. 状态与过期 ──
    if !key_is_usable(&record.status, record.expires_at, base::now_millis()) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    // ── 4. secret 比对（常量时间；比较哈希，不比明文）──
    if !key::constant_time_eq(&key::hash_secret(secret), &record.secret_hash) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    // ── 5. 外部标识规范化（不合法一律 401，不建号）──
    let external_user_id =
        identity::normalize_external_user_id(&raw_external_id).ok_or(StatusCode::UNAUTHORIZED)?;
    // app_id 取自本表、由 FacAI 生成，正常必合法；不合法说明数据被手工写坏 → 500 而非 401
    // （401 会把「数据损坏」误导成「调用方凭据错误」）
    let app_id = identity::normalize_app_id(&record.app_id).ok_or_else(|| {
        tracing::error!(
            key_id = %record.key_id,
            app_id = %record.app_id,
            "租户 key 的 app_id 形态非法，无法构造影子用户名"
        );
        StatusCode::INTERNAL_SERVER_ERROR
    })?;

    // ── 6. 解析或开户（幂等；决策 7 的开关在 identity 层生效）──
    let external = identity::resolve_or_create(
        &state.db,
        record.tenant_id,
        &app_id,
        &external_user_id,
        display_name.as_deref(),
        state.external_auto_provision,
    )
    .await
    .map_err(|e| match e {
        // 未开户且自动开户关闭 → 认证失败（401，不泄露「标识未开户」这一事实）
        ApiError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
        // 其余（DB 故障 / 数据不一致）→ 500，不伪装成认证失败
        other => {
            tracing::error!(error = ?other, "外部身份解析失败");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    })?;

    // ── 7. 注入 AuthUser（与 JWT 通道产出完全同构）──
    req.extensions_mut().insert(AuthUser {
        user_id: external.user_id,
        tenant_id: external.tenant_id,
        username: external.username,
        // `role` 恒为 User，**不从库读**（ADR-058 决策 3）：
        // 影子账号若获得 admin 角色，会命中 `/media` 的同租户管理员豁免分支，
        // 从而跨用户读取本租户全部产物（ADR-057 负面后果 3 明示的越权路径）。
        // 影子行本由本通道自动创建，角色就不该有「从库里读出来」的路径——
        // 硬编码是安全约束的表达，不是偷懒。将来若需外部管理员，那是新决策。
        role: UserRole::User,
    });

    Ok(next.run(req).await)
}

/// key 是否可用：状态为 `active` **且**未过期（ADR-057 决策 2 / 14）。
///
/// 抽为纯函数（`now_ms` 入参而非内部取时钟）便于单测覆盖三条边界：
/// 禁用态、过期态、无过期时间（`None` = 永不过期）。
///
/// **判定必须在 Rust 层而不是下推 SQL `WHERE`**（步骤 05 设计要点 7）：
/// 把 `status = 'active'` 放进 WHERE 会让「key 不存在」与「key 被禁用」在 SQL 层就合并，
/// 管理端将无法再列出禁用态的 key——而决策 14 的「禁用」正是最重要的可观测状态。
pub(crate) fn key_is_usable(status: &str, expires_at: Option<i64>, now_ms: i64) -> bool {
    // 未知 status 由 `from_db_str` 回退为 Disabled（fail-closed），此处无需再判
    if KeyStatus::from_db_str(status) != KeyStatus::Active {
        return false;
    }
    // `None` = 不过期；`Some(exp)` 时「已过期」判定用 `now > exp`（等于过期时刻仍可用一瞬，
    // 与毫秒时间戳的比较语义一致：`exp` 是「最后一毫秒仍有效」）
    expires_at.map(|exp| now_ms <= exp).unwrap_or(true)
}

/// 读取必需的请求头（缺失 / 非 UTF-8 → 401）。
fn required_header(req: &Request<axum::body::Body>, name: &str) -> Result<String, StatusCode> {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .ok_or(StatusCode::UNAUTHORIZED)
}
