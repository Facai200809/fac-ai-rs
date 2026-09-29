//! 外部身份解析与影子账号开户（ADR-058 决策 1 / 6 / 7 / 8）。
//!
//! ## 为什么在 gateway 而非 shared
//!
//! `shared/db/` 是泛型 CRUD，红线明确「db 不得依赖具体 models」（`ARCHITECTURE.md` §3.2-4）；
//! `shared/models/` 只描述结构不含查询逻辑（§3.2-3）。开户逻辑绑定具体 entity，且**只有
//! open 通道消费**（内部 JWT 通道的用户由管理面创建），故留在 `gateway/`。
//! 这不是「没来得及下沉」，而是依赖方向的必然结果。
//!
//! ## 消费者
//!
//! 阶段 2 的 `tenant_key_auth` 中间件在验证租户 key 后调用 [`resolve_or_create`]，
//! 把「(租户, 应用, 外部标识)」换成内部影子 `user_id`，再注入 `AuthUser` —— 此后
//! 归属校验、列表隔离、产物归属、审计全部复用既有机制，**业务层零改动**。

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set, SqlErr};

use crate::gateway::error::ApiError;
use crate::shared::db::{operator, reader};
use crate::shared::models::system::{ext_user_identity, user};
use crate::shared::schema::system::{UserKind, UserRole};

/// 影子账号的密码哈希哨兵值（ADR-058 决策 6）。
///
/// **不是合法的 argon2 PHC 字符串**，故 `auth::verify_password` 对其返回 `Err`（而非 `Ok(false)`）。
/// 这一点决定了登录路径的顺序约束：**必须在校验密码之前按 `kind` 拒绝**，
/// 否则会走到 `verify_password(...)?` 把 `Err` 转成 500，既泄露「该用户存在」也给出错误状态码。
pub(crate) const SHADOW_PASSWORD_SENTINEL: &str = "!external-no-login";

/// 影子账号用户名前缀（决策 8：全局唯一命名空间）。
pub(crate) const SHADOW_USERNAME_PREFIX: &str = "ext";

/// 影子用户名各段之间的分隔符（ADR-058 决策 8）。
///
/// **为什么是双下划线而非单个 `.`**：外部平台的用户标识经常自带 `.`（如 `a.b`、`order.v2`），
/// 若以 `.` 做分段符，就必须禁止 `.` 进入标识，否则分段不可逆——这是早期实现踩到的真实约束。
/// 改以 `__` 分段后，`.` 降为普通可见字符可原样保留，代价变成「标识自身不得含 `__`」。
/// 两者都是「禁止而非转义」，理由一致：让影子用户名在运维排查时仍可肉眼分段。
pub(crate) const SHADOW_USERNAME_SEP: &str = "__";

/// 外部用户标识的长度上限（**策略上限，不是列宽推导**）。
///
/// 真正的定长约束在映射表：`ext_user_identities.external_user_id` 是 `VARCHAR(256)`、
/// `app_id` 是 `VARCHAR(64)`（唯一键组成列，定长以保住 B-tree 索引可用，见
/// `m20260928_000001_external_user_identities.rs`）；`sys_users.username` 则是**无长度上限**的
/// `varchar`（`m20260801_000001_initial.rs` 用 `.string()`，PG 不写长度即无界）。
/// 200 是给「`ext__{tenant}__{app}__{ext_id}` 三段拼接」留出可读余量的策略值。
const EXTERNAL_USER_ID_MAX_LEN: usize = 200;

/// 外部应用标识的防御性长度上限（FacAI 生成形态为 `app_` + 16 位 hex = 20 字符）。
const APP_ID_MAX_LEN: usize = 24;

/// 外部身份解析结果：外部平台声明的用户在 FacAI 里的影子身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalIdentity {
    /// 影子行 `sys_users.id`——同时是 `AuthUser.user_id`
    pub user_id: i64,
    /// 影子行所属租户
    pub tenant_id: i64,
    /// 影子用户名（`ext__{tenant_id}__{app_id}__{external_user_id}`）
    pub username: String,
    /// 展示名（以 `sys_users` 影子行为权威）
    pub display_name: Option<String>,
}

/// 构造影子账号的用户名（ADR-058 决策 8）。
///
/// 形如 `ext__{tenant_id}__{app_id}__{external_user_id}`。`sys_users.username` 是**全局唯一**
/// （非 `(tenant_id, username)`），故三段拼成全局唯一命名空间；**不改动唯一约束**（决策 8）。
///
/// # Panics 边界
/// 不做长度截断——超长由调用方在 [`normalize_external_user_id`] 阶段拒绝（401），
/// 本函数假定入参已通过规范化。
pub fn shadow_username(tenant_id: i64, app_id: &str, external_user_id: &str) -> String {
    format!(
        "{SHADOW_USERNAME_PREFIX}{SHADOW_USERNAME_SEP}{tenant_id}{SHADOW_USERNAME_SEP}{app_id}{SHADOW_USERNAME_SEP}{external_user_id}"
    )
}

/// 规范化外部用户标识（ADR-058 负面后果 3 的残留风险收口）。
///
/// 返回 `None` 表示不可接受（调用方据此返回 401，不建号）：
/// - 空串 / 全空白
/// - 超长（> 200 字符）
/// - 含 `__`（影子用户名的分段符，含之则 `ext__{t}__{a}__{e}` 无法反推哪部分是标识）
/// - 含控制字符 / 非可见 ASCII 之外的字符集（含内部空白）
///
/// 说明：**`.` 不是禁止字符**——改分隔符为 `__` 正是为了放行含 `.` 的外部标识（ADR-058 决策 8）。
/// **只做字符集与长度约束，不做语义改写**（除前后空格 trim 外不改写）——
/// 外部标识的语义归外部平台，FacAI 改写了会导致「同一用户两次调用得到两个影子账号」。
pub fn normalize_external_user_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > EXTERNAL_USER_ID_MAX_LEN {
        return None;
    }
    // `__` 是影子用户名的分段符；禁止而非转义，保证用户名在运维排查时可肉眼解析
    if trimmed.contains(SHADOW_USERNAME_SEP) {
        return None;
    }
    // 可见 ASCII（0x21..=0x7E）：排除控制字符与内部空白（`.` 在可见 ASCII 内，放行）
    if !trimmed.chars().all(|c| c.is_ascii_graphic()) {
        return None;
    }
    Some(trimmed.to_string())
}

/// 规范化外部应用标识。
///
/// `app_id` 由 FacAI 生成（`app_` + 16 位小写 hex，见 plan 057-058 步骤 06），本函数仅做
/// **防御性校验**——防止手工写库注入含 `__` / 空白 / 大写的非法值破坏影子用户名三段结构。
pub fn normalize_app_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > APP_ID_MAX_LEN {
        return None;
    }
    // 生成形态（`app_` + hex）只含单个 `_`，`__` 只可能来自手工写坏 → 与分隔符同义，必须拒绝
    if trimmed.contains(SHADOW_USERNAME_SEP) {
        return None;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// 解析或开户（幂等，ADR-058 决策 7）。
///
/// # 流程
/// ```text
/// 1. SELECT ext_user_identities
///      WHERE tenant_id = ? AND app_id = ? AND external_user_id = ?
///        AND deleted_at IS NULL
///    命中 → 读 sys_users 影子行（校验 kind = external，不一致即 Internal 报错）
///           → 可选回填 display_name（仅当入参非空且与库中不同）
///           → 返回 ExternalIdentity
///
/// 2. 未命中：
///    a) auto_provision == false → Err(Unauthorized)     —— 应用级开关关闭（决策 7）
///    b) INSERT sys_users 影子行：
///         tenant_id      = 入参
///         username       = shadow_username(...)
///         password_hash  = SHADOW_PASSWORD_SENTINEL
///         role           = "user"                       —— 恒为普通用户（决策 3）
///         kind           = "external"
///         status         = "active"
///         display_name   = 入参
///       → 唯一约束冲突（username 撞名 / 并发）→ 回到步骤 1 重查一次
///         命中即返回；仍未命中 → Err(Internal)
///
///    c) INSERT ext_user_identities 映射行
///       → 唯一约束冲突（并发首调）→ 重查映射行，命中即返回此已建身份
///         仍未命中 → Err(Internal)
///
/// 3. 返回 ExternalIdentity
/// ```
///
/// # 为什么先建 `sys_users` 再建映射行，且失败时重查
/// ADR-058 决策 7 要求「并发首调以唯一索引 + 冲突重查保证只建一行」。
/// 映射表的唯一键冲突是**最终仲裁点**：两个并发请求可能各建一行影子 `sys_users`，
/// 但只有一个能插入映射行；另一个重查映射行即拿到胜者的 `user_id`。
/// 落败的那行影子账号成为**孤儿**（无映射引用），这是本方案接受的代价——
/// 概率极低（同一标识的首调并发），且能被数据库唯一索引保证「映射只一行」，
/// 而「映射只一行」才是归属正确性的前提。
///
/// `auto_provision` 由应用（`app_id` 对应的一把租户 key）的配置决定；关闭时未开户标识
/// 一律 401，避免「任何外部标识都能凭一把 key 无限建号」。
pub async fn resolve_or_create(
    db: &DatabaseConnection,
    tenant_id: i64,
    app_id: &str,
    external_user_id: &str,
    display_name: Option<&str>,
    auto_provision: bool,
) -> Result<ExternalIdentity, ApiError> {
    // 1. 命中映射表 → 直接返回既有影子身份（幂等）
    if let Some(mapping) = find_mapping(db, tenant_id, app_id, external_user_id).await? {
        return load_shadow_identity(db, mapping, display_name).await;
    }

    // 2a. 未开户 + 应用级开关关闭 → 401，且不建任何行
    if !auto_provision {
        return Err(ApiError::Unauthorized(
            "外部身份未开户，且当前应用未开启自动开户".into(),
        ));
    }

    // 2b. 建影子 sys_users 行
    let username = shadow_username(tenant_id, app_id, external_user_id);
    let active = user::ActiveModel {
        tenant_id: Set(tenant_id),
        username: Set(username.clone()),
        password_hash: Set(SHADOW_PASSWORD_SENTINEL.to_string()),
        role: Set(UserRole::User.to_db_str().to_string()),
        kind: Set(UserKind::External.to_db_str().to_string()),
        display_name: Set(display_name.map(str::to_string)),
        status: Set("active".to_string()),
        ..Default::default()
    };

    let shadow_user_id = match operator::insert(db, active).await {
        Ok(model) => model.id,
        Err(e) if is_unique_violation(&e) => {
            // 并发首调：另一请求可能已建同名影子行（username 全局唯一）→ 先重查映射
            if let Some(mapping) = find_mapping(db, tenant_id, app_id, external_user_id).await? {
                return load_shadow_identity(db, mapping, display_name).await;
            }
            // 映射行尚未落库：同名影子行必然来自同一 (租户, 应用, 外部标识)，复用它继续建映射
            reader::one(
                db,
                user::Entity::find()
                    .filter(user::Column::Username.eq(&username))
                    .filter(user::Column::DeletedAt.is_null()),
            )
            .await?
            .map(|m| m.id)
            .ok_or_else(|| {
                ApiError::Internal(anyhow::anyhow!(
                    "影子账号用户名冲突但查不到既有行：{username}"
                ))
            })?
        }
        Err(e) => return Err(ApiError::Internal(e)),
    };

    // 2c. 建映射行
    let active_mapping = ext_user_identity::ActiveModel {
        tenant_id: Set(tenant_id),
        app_id: Set(app_id.to_string()),
        external_user_id: Set(external_user_id.to_string()),
        user_id: Set(shadow_user_id),
        display_name: Set(display_name.map(str::to_string)),
        ..Default::default()
    };

    let mapping = match operator::insert(db, active_mapping).await {
        Ok(m) => {
            // 开户审计（ADR-058 负面后果 2）：持 key 方可声明任意外部标识，开户必须留痕，
            // 否则「谁在哪个应用下开了哪些外部身份」不可追溯。载体为结构化日志、不落 DB
            // （与 ADR-057 负面后果 7 的签发审计同形态；DB 落档另立决策）。此处只记开户本身，
            // 幂等复用与并发落败分支不记——它们没有新建任何身份。
            tracing::info!(
                tenant_id = m.tenant_id,
                app_id = %m.app_id,
                external_user_id = %m.external_user_id,
                shadow_user_id = m.user_id,
                "外部身份自动开户"
            );
            m
        }
        Err(e) if is_unique_violation(&e) => {
            // 唯一键冲突是最终仲裁点：另一请求已抢先建立映射 → 用胜者的 user_id
            find_mapping(db, tenant_id, app_id, external_user_id)
                .await?
                .ok_or_else(|| {
                    ApiError::Internal(anyhow::anyhow!(
                        "身份映射唯一键冲突但重查不到映射行：({tenant_id}, {app_id}, {external_user_id})"
                    ))
                })?
        }
        Err(e) => return Err(ApiError::Internal(e)),
    };

    Ok(ExternalIdentity {
        user_id: mapping.user_id,
        tenant_id: mapping.tenant_id,
        username,
        display_name: mapping.display_name,
    })
}

/// 按「(租户, 应用, 外部标识)」查身份映射行（强制 `deleted_at IS NULL`）。
///
/// `deleted_at` 过滤不可省：部分唯一索引只约束未软删行，软删（解绑）后同一标识可重新开户，
/// 故查询必须与索引口径一致，否则会命中历史解绑行。
async fn find_mapping(
    db: &DatabaseConnection,
    tenant_id: i64,
    app_id: &str,
    external_user_id: &str,
) -> Result<Option<ext_user_identity::Model>, ApiError> {
    reader::one(
        db,
        ext_user_identity::Entity::find()
            .filter(ext_user_identity::Column::TenantId.eq(tenant_id))
            .filter(ext_user_identity::Column::AppId.eq(app_id))
            .filter(ext_user_identity::Column::ExternalUserId.eq(external_user_id))
            .filter(ext_user_identity::Column::DeletedAt.is_null()),
    )
    .await
    .map_err(ApiError::Internal)
}

/// 由映射行加载影子身份，并按需回填展示名。
///
/// 展示名以 `sys_users` 影子行为**权威**（映射行的 `display_name` 只是开户时的快照）。
async fn load_shadow_identity(
    db: &DatabaseConnection,
    mapping: ext_user_identity::Model,
    display_name: Option<&str>,
) -> Result<ExternalIdentity, ApiError> {
    let shadow = reader::one(
        db,
        user::Entity::find_by_id(mapping.user_id).filter(user::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| {
        ApiError::Internal(anyhow::anyhow!(
            "身份映射指向的影子账号不存在：user_id={}",
            mapping.user_id
        ))
    })?;

    // 映射必须指向 kind = external 的影子行；否则说明有代码绕过开户逻辑写坏了数据
    if UserKind::from_db_str(&shadow.kind) != UserKind::External {
        return Err(ApiError::Internal(anyhow::anyhow!(
            "身份映射指向平台账号（kind={}），数据已损坏：user_id={}",
            shadow.kind,
            mapping.user_id
        )));
    }

    // 展示名回填：仅当入参非空且与库中不同（避免每次请求都写库）
    let effective_display = match display_name {
        Some(name) if shadow.display_name.as_deref() != Some(name) => {
            let mut active: user::ActiveModel = shadow.clone().into();
            active.display_name = Set(Some(name.to_string()));
            operator::update(db, active).await?.display_name
        }
        _ => shadow.display_name.clone(),
    };

    Ok(ExternalIdentity {
        user_id: shadow.id,
        tenant_id: shadow.tenant_id,
        username: shadow.username,
        display_name: effective_display,
    })
}

/// 判断错误是否为唯一约束冲突（并发开户的正常分支）。
fn is_unique_violation(err: &anyhow::Error) -> bool {
    err.downcast_ref::<sea_orm::DbErr>()
        .and_then(|e| e.sql_err())
        .map(|e| matches!(e, SqlErr::UniqueConstraintViolation(_)))
        .unwrap_or(false)
}
