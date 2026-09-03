//! Skill 管理 handler：技能的列表 / 详情 / 上传 / 删除 / 启停 / 可见性。
//!
//! list 需合并平台级记录（`tenant_id IN (auth.tenant_id, 0)`），声明式 List View
//! 仅做单值过滤，无法满足；upload 为 multipart，超出 Endpoint 的 `Body: DeserializeOwned` 约束。
//! enable / disable / visibility 均已回归 Endpoint 框架（独立 axum handler 不再需要）。
//! 仅 upload 保留为独立 axum handler，在 router.rs 中手动注册路由。
//!
//! upload 语义（zip 异步）：接收单个 .zip 压缩包 → 落盘 staging → 入队 `skill_import_jobs`
//! → 立即返回 `{job_id, status:"accepted"}`；解压/校验/落库在 worker 异步执行，
//! 前端通过 GET /skill/import/{id} 轮询状态。

// selfcheck:ignore-coverage

use std::path::PathBuf;

use axum::extract::{Multipart, State};
use axum::response::Json;
use axum::Extension;
use axum::body::Bytes;
use sea_orm::{
    ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::gateway::error::ApiError;
use crate::gateway::handler::endpoint::{Endpoint, NoBody, NoQuery, Req};
use crate::gateway::handler::Namespace;
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::AppState;
use crate::shared::db::{operator, reader};
use crate::shared::models::agent::agent_skill::{self, Entity as AgentSkillEntity};
use crate::shared::models::agent::skill_import_job::{self, Entity as SkillImportJobEntity};
use crate::shared::models::base;
use crate::shared::schema::common::{PaginatedResult, Pagination};
use crate::shared::schema::agent::{Visibility, VisibilityRequest};
use crate::shared::schema::skill::{
    SkillApiDTO, SkillImportAcceptResponse, SkillImportStatusDto,
};

// ── 路由组 ──

/// Skill 资源路由组。
///
/// list / detail / delete / enable / disable / visibility / import-status 通过 Endpoint 注册；
/// 仅 upload（multipart）为独立 axum handler，在 router.rs 中手动挂载路由。
pub fn group() -> Namespace<AppState> {
    Namespace::new("skill", "技能管理接口", "/skill")
        .endpoint(Endpoint::new(
            "/list",
            "GET",
            "分页查询技能列表",
            |s, r| Box::pin(list_skills(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "GET",
            "查询单条技能详情",
            |s, r| Box::pin(get_skill_detail(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "DELETE",
            "删除技能（软删 + 删文件目录）",
            |s, r| Box::pin(delete_skill(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/enable",
            "PUT",
            "启用技能",
            |s, r| Box::pin(enable_skill(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/disable",
            "PUT",
            "停用技能",
            |s, r| Box::pin(disable_skill(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}/visibility",
            "PATCH",
            "设置技能可见性（private | tenant | global）",
            |s, r| Box::pin(set_skill_visibility(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/import/{id}",
            "GET",
            "查询技能导入任务状态（zip 异步，轮询用）。配合 POST /skill/upload：先上传 .zip 受理拿到 job_id，再轮询本接口直至终态。status 取值：pending（排队中）/ claimed（worker 解压校验中）/ completed（成功，含 skill_name 与 file_count）/ failed（失败，含 error_message）。",
            |s, r| Box::pin(get_skill_import_status(s, r)),
        ))
}

// ── 查询参数 & 路径参数 ──

/// list 端点的查询参数
#[derive(Deserialize, IntoParams)]
struct SkillListQuery {
    /// 页码（从 1 开始）
    #[serde(default)]
    page: Option<u64>,
    /// 每页数量（1-200）
    #[serde(default)]
    per_page: Option<u64>,
}

/// 路径参数 {id}
#[derive(Deserialize)]
struct IdPath {
    id: i64,
}

// ── Endpoint handler（list / detail / delete）──

/// 分页查询技能列表（合并 tenant_id IN (auth.tenant_id, 0)）
async fn list_skills(
    state: AppState,
    req: Req<NoBody, SkillListQuery>,
) -> Result<PaginatedResult<Vec<SkillApiDTO>>, ApiError> {
    let auth = req.auth()?;
    let query = req.query();

    let pagination = Pagination::new(
        query.page.unwrap_or(1),
        query.per_page.unwrap_or(20),
    );

    let select = AgentSkillEntity::find()
        .filter(agent_skill::Column::TenantId.is_in(vec![auth.tenant_id, 0]))
        .filter(agent_skill::Column::DeletedAt.is_null())
        .order_by_desc(agent_skill::Column::CreatedAt);

    let total = select.clone().count(&state.db).await?;
    let items = select
        .offset(pagination.offset())
        .limit(pagination.per_page)
        .all(&state.db)
        .await?;

    let dtos: Vec<SkillApiDTO> = items.iter().map(model_to_dto).collect();
    let total_pages = if total == 0 {
        0
    } else {
        total.div_ceil(pagination.per_page)
    };

    Ok(PaginatedResult {
        items: dtos,
        total,
        page: pagination.page,
        per_page: pagination.per_page,
        total_pages,
    })
}

/// 查询单条技能详情
async fn get_skill_detail(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<SkillApiDTO, ApiError> {
    let path: IdPath = req.path()?;
    let model = reader::one(
        &state.db,
        AgentSkillEntity::find_by_id(path.id)
            .filter(agent_skill::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("技能 {} 不存在", path.id)))?;
    Ok(model_to_dto(&model))
}

/// 删除技能（软删 agent_skill + 删除 skills/{name}/ 目录）
///
/// 软删保留 DB 审计追溯，物理删文件释放沙箱空间。
/// 删目录失败仅记 warn 不阻断 DB 软删（文件可后续清理）。
async fn delete_skill(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<SkillApiDTO, ApiError> {
    let path: IdPath = req.path()?;
    let model = reader::one(
        &state.db,
        AgentSkillEntity::find_by_id(path.id)
            .filter(agent_skill::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("技能 {} 不存在", path.id)))?;

    let dto = model_to_dto(&model);
    let skill_name = model.name.clone();
    let active: agent_skill::ActiveModel = model.into();
    operator::soft_delete(&state.db, active).await?;

    // 删除文件目录（失败不阻断流程）
    let skill_dir = PathBuf::from(&state.skills_dir).join(&skill_name);
    if skill_dir.exists() {
        if let Err(e) = tokio::fs::remove_dir_all(&skill_dir).await {
            tracing::warn!(skill = %skill_name, error = %e, "删除技能目录失败，文件可后续清理");
        }
    }

    Ok(dto)
}

// ── 独立 axum handler（上传）──
//
// upload 为 multipart/form-data，超出 Endpoint 的 `Body: DeserializeOwned` 约束，
// 故保留独立 axum handler，在 router.rs 中手动注册路由。
// enable / disable / visibility 均已回归 Endpoint 框架。

/// 启用技能（PUT /skill/{id}/enable）
async fn enable_skill(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<SkillApiDTO, ApiError> {
    let path: IdPath = req.path()?;
    set_skill_enabled(&state, path.id, true).await
}

/// 停用技能（PUT /skill/{id}/disable）
async fn disable_skill(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<SkillApiDTO, ApiError> {
    let path: IdPath = req.path()?;
    set_skill_enabled(&state, path.id, false).await
}

/// 上传技能（POST /skill/upload, multipart/form-data，zip 异步）
///
/// 字段：file（单个 .zip 压缩包 + 可选 description）。
/// 流程：消费 multipart → 校验 .zip → 落盘 staging → 插入 `skill_import_jobs`（pending）
/// → 立即返回 `{job_id, status:"accepted"}`。解压/校验/落库由 worker 异步完成，
/// 前端通过 GET /skill/import/{job_id} 轮询最终状态。
pub async fn upload_skill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    mut multipart: Multipart,
) -> Result<Json<SkillImportAcceptResponse>, ApiError> {
    // 1. 消费 multipart：单个 .zip 文件 + 可选 description
    let mut zip_bytes: Option<Bytes> = None;
    let mut filename_override: Option<String> = None;
    let mut description_override: Option<String> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::Validation(format!("multipart 解析失败: {e}")))?
    {
        let field_name = field.name().unwrap_or_default().to_string();

        if field_name == "description" {
            let text = field
                .text()
                .await
                .map_err(|e| ApiError::Validation(format!("读取 description 失败: {e}")))?;
            description_override = Some(text);
        } else {
            let filename = field.file_name().unwrap_or_default().to_string();
            if filename.is_empty() {
                continue;
            }
            if !filename.to_ascii_lowercase().ends_with(".zip") {
                return Err(ApiError::Validation(format!(
                    "不支持的文件类型: {filename}（请上传 .zip 压缩包）"
                )));
            }
            zip_bytes = Some(
                field
                    .bytes()
                    .await
                    .map_err(|e| ApiError::Validation(format!("读取文件 {filename} 失败: {e}")))?,
            );
            filename_override = Some(filename);
        }
    }

    let zip_bytes = zip_bytes.ok_or_else(|| {
        ApiError::Validation("缺少技能压缩包（file 字段，须为 .zip）".into())
    })?;

    // 2. 落盘到 {staging}/{next_id}.zip（雪花 ID 作文件名，防路径注入）
    let staging_dir = PathBuf::from(&state.skill_import_staging);
    tokio::fs::create_dir_all(&staging_dir).await.map_err(|e| {
        ApiError::Internal(anyhow::anyhow!("创建 staging 目录失败: {staging_dir:?}: {e}"))
    })?;
    let staging_path = staging_dir.join(format!("{}.zip", base::next_id()));
    tokio::fs::write(&staging_path, &zip_bytes).await.map_err(|e| {
        ApiError::Internal(anyhow::anyhow!("写入 zip 失败: {staging_path:?}: {e}"))
    })?;

    // 3. 入队 skill_import_jobs（status=pending），立即返回受理
    let filename = filename_override.unwrap_or_else(|| {
        format!("{}.zip", staging_path.file_name().unwrap_or_default().to_string_lossy())
    });
    let active = skill_import_job::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        user_id: Set(auth.user_id),
        status: Set("pending".into()),
        filename: Set(filename),
        staging_zip_path: Set(staging_path.to_string_lossy().into_owned()),
        description: Set(description_override),
        ..Default::default()
    };
    let job = operator::insert(&state.db, active).await?;

    tracing::info!(
        job_id = job.id,
        tenant_id = job.tenant_id,
        "skill 导入已入队"
    );

    Ok(Json(SkillImportAcceptResponse {
        job_id: job.id.into(),
        status: "accepted".into(),
    }))
}

/// 查询技能导入任务状态（GET /skill/import/{id}，轮询用）
async fn get_skill_import_status(
    state: AppState,
    req: Req<NoBody, NoQuery>,
) -> Result<SkillImportStatusDto, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;

    let model = reader::one(
        &state.db,
        SkillImportJobEntity::find_by_id(path.id)
            .filter(skill_import_job::Column::TenantId.eq(auth.tenant_id))
            .filter(skill_import_job::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("导入任务 {} 不存在", path.id)))?;

    Ok(SkillImportStatusDto {
        job_id: model.id.into(),
        status: model.status,
        skill_name: model.skill_name,
        file_count: model.file_count.map(|v| v as u64),
        error_message: model.error_message,
    })
}

// ── 辅助函数 ──

/// Model → DTO 转换
pub(crate) fn model_to_dto(m: &agent_skill::Model) -> SkillApiDTO {
    SkillApiDTO {
        id: m.id.into(),
        name: m.name.clone(),
        description: m.description.clone(),
        source: m.source.clone(),
        trust: m.trust_level.clone(),
        enabled: m.enabled,
        version: m.version.clone(),
        author: m.author.clone(),
        created_at: m.created_at,
        updated_at: m.updated_at,
    }
}

/// 启用/停用技能的公共逻辑
async fn set_skill_enabled(
    state: &AppState,
    id: i64,
    enabled: bool,
) -> Result<SkillApiDTO, ApiError> {
    let model = reader::one(
        &state.db,
        AgentSkillEntity::find_by_id(id).filter(agent_skill::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("技能 {} 不存在", id)))?;

    let mut active: agent_skill::ActiveModel = model.into();
    active.enabled = Set(enabled);
    let updated = operator::update(&state.db, active).await?;
    Ok(model_to_dto(&updated))
}

/// 设置技能可见性（PATCH /skill/{id}/visibility）
///
/// 可见性管理（ADR-031 §12.2）：仅租户内资源（tenant_id 匹配）+ owner 本人/平台可改。
async fn set_skill_visibility(
    state: AppState,
    req: Req<VisibilityRequest, NoQuery>,
) -> Result<SkillApiDTO, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    let body = req.body();
    let id = path.id;

    let visibility = Visibility::from_db_str(&body.visible)
        .ok_or_else(|| ApiError::Validation(format!("无效的可见性: {}", body.visible)))?;

    let model = reader::one(
        &state.db,
        AgentSkillEntity::find_by_id(id).filter(agent_skill::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("技能 {} 不存在", id)))?;

    // 租户 + owner 隔离：非本租户 / 非本人（非平台）不可改可见性
    if model.tenant_id != auth.tenant_id && model.tenant_id != 0 {
        return Err(ApiError::Forbidden(format!("技能 {} 不属于当前租户", id)));
    }
    if model.owner_user_id != 0 && model.owner_user_id != auth.user_id {
        return Err(ApiError::Forbidden(format!(
            "技能 {} 非本人所有，无权修改可见性",
            id
        )));
    }

    let mut active: agent_skill::ActiveModel = model.into();
    active.visibility = Set(visibility.to_db_str().to_string());
    let updated = operator::update(&state.db, active).await?;
    Ok(model_to_dto(&updated))
}
