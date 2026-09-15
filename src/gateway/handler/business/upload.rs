//! 用户文件上传 handler——POST /upload/{conversation_id}（ADR-053）。
//!
//! 前端上传文件到会话工作空间 `{workspace_root}/conv-{conversation_id}/uploads/`，返回
//! workspace 相对路径（如 `uploads/report.md`）；随后在 POST /chat 的消息 file 块中引用
//! 该路径，AI 据此调 read_file 工具读取分析。
//!
//! 独立 axum handler（multipart/form-data 超出 Endpoint 框架的 `Body: DeserializeOwned` 约束），
//! 在 router.rs 手动挂载路由 + OpenAPI 存根。
//!
//! 安全复用（不重复实现）：
//! - 会话归属校验 + 管理员豁免（对齐 media.rs）
//! - 路径越界防护 `resolve_workspace_path`（shared/schema/artifact.rs）
//! - 扩展名白名单 `is_allowed_artifact_extension`（shared/policy/artifact.rs）

use std::path::{Path, PathBuf};

use axum::body::Bytes;
use axum::extract::{Multipart, Path as AxumPath, State};
use axum::response::Json;
use axum::Extension;

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::gateway::error::ApiError;
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::AppState;
use crate::shared::models::base;
use crate::shared::models::chat::conversation;
use crate::shared::policy::artifact::is_allowed_artifact_extension;
use crate::shared::schema::artifact::{format_file_size, resolve_workspace_path};
use crate::shared::schema::chat::UploadFileResponse;
use crate::shared::schema::system::UserRole;

/// 单文件大小上限（10MB，硬编码。防止大文件耗尽磁盘/内存）
const MAX_UPLOAD_BYTES: u64 = 10 * 1024 * 1024;

/// POST /upload/{conversation_id}——上传用户文件到会话工作空间 uploads/ 目录
///
/// 鉴权链路（对齐 /chat 与 /media）：
/// 1. `jwt_auth` 全局中间件 → 注入 AuthUser
/// 2. 会话归属校验：conversation 存在 + tenant_id 匹配 +（user_id 匹配，管理员豁免——
///    SuperAdmin/TenantAdmin 可跨用户上传本租户会话，语义对齐 /media）
///
/// 安全：文件名仅保留 basename（防路径注入）+ `resolve_workspace_path` 越界防护 +
/// `is_allowed_artifact_extension` 类型白名单 + 10MB 大小上限 + 重名追加雪花 ID 后缀防覆盖。
///
/// 返回 workspace 相对路径 `uploads/<文件名>`，前端在 chat file 块中复用。
pub async fn upload_file(
    State(state): State<AppState>,
    auth: Extension<AuthUser>,
    AxumPath(conversation_id): AxumPath<i64>,
    mut multipart: Multipart,
) -> Result<Json<UploadFileResponse>, ApiError> {
    // 1. 会话归属校验（tenant 隔离 + 软删 + user 归属 / 管理员豁免，对齐 media.rs）
    let conv = conversation::Entity::find_by_id(conversation_id)
        .filter(conversation::Column::TenantId.eq(auth.tenant_id))
        .filter(conversation::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound("conversation 不存在".into()))?;

    let is_admin = matches!(auth.role, UserRole::SuperAdmin | UserRole::TenantAdmin);
    if conv.user_id != auth.user_id && !is_admin {
        return Err(ApiError::Unauthorized("无权上传文件到该 conversation".into()));
    }

    // 2. 消费 multipart，取第一个带文件名的字段（字段名约定 `file`，但不强制）
    let (filename, bytes) = extract_upload_field(&mut multipart).await?;

    // 3. 清洗文件名：仅保留 basename（去路径组分，防路径注入）
    let clean_name = sanitize_filename(&filename)?;

    // 4. 类型白名单（复用 write_file 同一事实源 ALLOWED_ARTIFACT_EXTENSIONS）
    if !is_allowed_artifact_extension(&clean_name) {
        return Err(ApiError::Validation(format!(
            "不支持的文件类型: {filename}（扩展名不在允许白名单内）"
        )));
    }

    // 5. 大小上限（在读取后再校验，Multipart.bytes 已整体载入内存）
    if bytes.len() as u64 > MAX_UPLOAD_BYTES {
        return Err(ApiError::Validation(format!(
            "文件过大：允许最大 {}，实际 {}",
            format_file_size(MAX_UPLOAD_BYTES),
            format_file_size(bytes.len() as u64),
        )));
    }

    // 6. 构造目标目录 {workspace_root}/conv-{id}/uploads/ 并确保存在
    let conv_workspace = PathBuf::from(&state.workspace_root).join(format!("conv-{conversation_id}"));
    let upload_dir = conv_workspace.join("uploads");
    tokio::fs::create_dir_all(&upload_dir).await.map_err(|e| {
        ApiError::Internal(anyhow::anyhow!("创建 uploads 目录失败: {upload_dir:?}: {e}"))
    })?;

    // 7. 重名处理：已存在则追加雪花 ID 后缀，避免覆盖
    let final_name = unique_name(&upload_dir, &clean_name);

    // 8. 路径越界防护（防御性校验最终相对路径；相对路径必安全）
    let rel = format!("uploads/{final_name}");
    let full = resolve_workspace_path(&conv_workspace, &rel)
        .ok_or_else(|| ApiError::Validation("非法路径".into()))?;

    // 9. 落盘
    tokio::fs::write(&full, &bytes).await.map_err(|e| {
        ApiError::Internal(anyhow::anyhow!("文件写入失败: {full:?}: {e}"))
    })?;

    // 10. 返回
    Ok(Json(UploadFileResponse {
        path: rel,
        filename: filename,
        size: format_file_size(bytes.len() as u64),
    }))
}

/// 消费 multipart，取第一个带文件名的字段字节
///
/// 遍历字段，跳过无文件名字段（如普通表单字段）；返回 `(原始文件名, 字节)`。
async fn extract_upload_field(
    multipart: &mut Multipart,
) -> Result<(String, Bytes), ApiError> {
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::Validation(format!("multipart 解析失败: {e}")))?
    {
        let filename = field.file_name().unwrap_or_default().to_string();
        if filename.is_empty() {
            continue;
        }
        let bytes = field
            .bytes()
            .await
            .map_err(|e| ApiError::Validation(format!("读取文件 {filename} 失败: {e}")))?;
        return Ok((filename, bytes));
    }
    Err(ApiError::Validation("缺少文件（file 字段）".into()))
}

/// 清洗文件名：仅保留 basename（去路径与 `..` 组分，防路径注入）
fn sanitize_filename(filename: &str) -> Result<String, ApiError> {
    let name = Path::new(filename)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty() && s != "." && s != "..")
        .ok_or_else(|| ApiError::Validation("非法文件名".into()))?;
    Ok(name)
}

/// 重名处理：目录下已存在同名文件则追加雪花 ID 后缀（`{stem}_{id}{ext}`）
fn unique_name(dir: &Path, filename: &str) -> String {
    if !dir.join(filename).exists() {
        return filename.to_string();
    }
    let p = Path::new(filename);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if ext.is_empty() {
        format!("{stem}_{}", base::next_id())
    } else {
        format!("{stem}_{}.{ext}", base::next_id())
    }
}