//! 产物文件下载 handler——GET /media/{conversation_id}/{*path}（ADR-028 Q1）。
//!
//! 一期最简：gateway 静态 media 路由直读对应 conversation 的 workspace 文件。
//! 鉴权 = JWT（全局中间件自动生效）+ 会话归属校验（管理员豁免，用户决策 Q1）；
//! 安全 = 路径越界防护 + 产物类型白名单——两者直接复用
//! `shared/schema/artifact.rs` 的路径工具（方案 A，用户已确认，gateway → shared 依赖合法）。

use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::gateway::error::ApiError;
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::AppState;
use crate::shared::models::chat::conversation;
use crate::shared::policy::artifact::is_allowed_display_artifact_extension;
use crate::shared::schema::artifact::resolve_workspace_path;
use crate::shared::schema::system::UserRole;

/// GET /media/{conversation_id}/{*path}——产物文件下载（ADR-028 Q1）
///
/// 鉴权链路：
/// 1. `jwt_auth` 全局中间件（/media 不在 PUBLIC_PATHS 白名单）→ 注入 AuthUser，缺 token 401
/// 2. 会话归属校验：conversation 存在 + tenant_id 匹配 +（user_id 匹配，管理员豁免——
///    SuperAdmin/TenantAdmin 可跨用户读取本租户产物，用户决策 Q1，spec/auth-contract 已登记差异）
/// 3. 路径校验：复用 shared/schema/artifact.rs 的 resolve_workspace_path（越界 → 404）
///    + is_allowed_display_artifact_extension（展示侧白名单，排除脚本类，ADR-044；白名单外 → 404）
/// 4. tokio::fs::read 读取 → 按扩展名静态 MIME 表回包
///
/// 错误语义：越界 / 白名单外 / 文件不存在统一 404，不泄露路径存在性（ADR-028 负面后果缓解）。
pub async fn get_media(
    State(state): State<AppState>,
    auth: axum::Extension<AuthUser>,
    Path((conversation_id, path)): Path<(i64, String)>,
) -> Result<Response, ApiError> {
    // 1. 查 conversation（tenant_id + 软删过滤），不存在 → 404
    let conv = conversation::Entity::find_by_id(conversation_id)
        .filter(conversation::Column::TenantId.eq(auth.tenant_id))
        .filter(conversation::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound("conversation 不存在".into()))?;

    // 2. 归属校验：user_id 匹配；管理员豁免（用户决策 Q1——管理员可跨用户读取本租户产物，
    //    便于管理侧预览任意会话产物；该差异已在 spec/auth-contract.md 显式登记）
    let is_admin = matches!(
        auth.role,
        UserRole::SuperAdmin | UserRole::TenantAdmin
    );
    if conv.user_id != auth.user_id && !is_admin {
        return Err(ApiError::Unauthorized("无权访问此 conversation 的产物".into()));
    }

    // 3. 按 conversation 派生隔离 workspace：{workspace_root}/conv-{id}/
    //    （对齐 session.rs derive_workspace 的隔离规则）
    let conv_workspace = PathBuf::from(&state.workspace_root).join(format!("conv-{conversation_id}"));

    // 4. 路径越界防护：resolve_workspace_path（相对路径 `..` 越界 + workspace 内绝对路径放行）
    let full = resolve_workspace_path(&conv_workspace, &path)
        .ok_or_else(|| ApiError::NotFound("路径越界".into()))?;

    // 5. 类型白名单：展示侧白名单（排除 ts/tsx/js/py/pyc 脚本类，ADR-044；非白名单一律 404）
    if !is_allowed_display_artifact_extension(&path) {
        return Err(ApiError::NotFound("产物类型不在白名单".into()));
    }

    // 6. 读文件（一期内存读取；超大文件流式响应留待二期）
    let bytes = tokio::fs::read(&full)
        .await
        .map_err(|_| ApiError::NotFound("产物文件不存在".into()))?;

    // 7. 按扩展名静态 MIME 表回包
    Ok((
        [(header::CONTENT_TYPE, mime_of(&path))],
        bytes,
    )
        .into_response())
}

/// 扩展名 → MIME 静态映射（仅白名单类型，无需 mime_guess 依赖）
///
/// `pub(crate)` 供单元测试覆盖（src/test/unit/media.rs）。
pub(crate) fn mime_of(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "md" => "text/markdown; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "ts" | "tsx" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}
