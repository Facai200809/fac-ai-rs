//! Skill 管理 handler：技能的列表 / 详情 / 创建 / 预览 / 更新 / 上传 / 删除 / 启停 / 可见性。
//!
//! list 需合并平台级记录（`tenant_id IN (auth.tenant_id, 0)`），声明式 List View
//! 仅做单值过滤，无法满足；upload / preview 为 multipart，超出 Endpoint 的 `Body: DeserializeOwned` 约束。
//! enable / disable / visibility / create / update 均已回归 Endpoint 框架
//! （独立 axum handler 不再需要）。
//!
//! 前端创建技能流程（表单直填）：`POST /skill/preview`（multipart zip，解压校验并把文件**直接落盘**
//! 到 `{skills_dir}/{tenant_id}/{name}/`，返回 name/description/version/author/allowed-tools/base_dir
//! 供回填输入组件，仅清理 staging 临时 zip）→ 用户二次编辑 → `POST /skill/create`（JSON 直填 DB 字段，
//! 必传 preview 返回的 base_dir 落库，免二次解析）。`PUT /skill/{id}` 更新元数据（改名时同步重命名目录）。

// selfcheck:ignore-coverage

use std::path::{Component, Path, PathBuf};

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
    SkillApiDTO, SkillCreateRequest, SkillImportAcceptResponse, SkillImportStatusDto,
    SkillPreviewResponse, SkillUpdateRequest,
};

/// 预览解析 zip 的条目数上限（zip-bomb 防护）
const PREVIEW_MAX_ENTRIES: usize = 1000;
/// 预览解析单文件（SKILL.md）读取大小上限
const PREVIEW_MAX_ENTRY_SIZE: u64 = 50 * 1024 * 1024;
/// 上传文件扩展名白名单（与 worker/skill_import 一致）
const ALLOWED_EXTENSIONS: &[&str] = &[
    "md", "json", "xls", "xlsx", "ppt", "pptx", "doc", "docx", "ts", "html", "py",
    "sh", "swift", "tsx", "xsd",
];

// ── 路由组 ──

/// Skill 资源路由组。
///
/// list / detail / create / update / delete / enable / disable / visibility / import-status
/// 通过 Endpoint 注册；仅 upload / preview（multipart）为独立 axum handler，在 router.rs 中手动挂载路由。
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
            "/create",
            "POST",
            "创建技能（JSON 直填 DB 字段，前端表单提交）。配合 POST /skill/preview：先解析 zip 回填字段、用户二次编辑后再调本接口落库。字段：name / description / trust_level / version / author / visibility / allowed_tools（新字段，激活期间允许使用的工具白名单）。",
            |s, r| Box::pin(create_skill(s, r)),
        ))
        .endpoint(Endpoint::new(
            "/{id}",
            "PUT",
            "更新技能元数据（改 name 时同步重命名技能目录；可选传入 base_dir，来自 preview 返回的落盘目录，传入时以此为准、改名时清除旧目录）。字段缺省则不更新；allowed_tools 为新字段，激活期间允许使用的工具白名单。",
            |s, r| Box::pin(update_skill(s, r)),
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

// ── Endpoint handler（create / update）──

/// 创建技能（POST /skill/create，JSON 直填 DB 字段）
///
/// 前端流程：先 POST /skill/preview 解析 zip 回填字段 → 用户二次编辑 → 调本接口落库。
/// 字段：name / description 必填；trust_level / version / author / visibility / allowed_tools
/// 缺省采用合理默认（medium / 0.0.0 / unknown / tenant / 未声明）。
/// 落库同时创建 `{skills_dir}/{tenant_id}/{name}/` 目录作为 base_dir（ADR-039 租户分目录）。
async fn create_skill(
    state: AppState,
    req: Req<SkillCreateRequest, NoQuery>,
) -> Result<SkillApiDTO, ApiError> {
    let auth = req.auth()?;
    let body = req.body();

    validate_skill_name(&body.name).map_err(ApiError::Validation)?;
    if body.description.trim().is_empty() {
        return Err(ApiError::Validation("description 不能为空".into()));
    }
    if body.description.len() > 1024 {
        return Err(ApiError::Validation(format!(
            "description 超过 1024 字符（{}）",
            body.description.len()
        )));
    }

    let trust_level = resolve_trust_level(body.trust_level.as_deref())?;
    let visibility = resolve_visibility(body.visibility.as_deref())?;
    let version = non_empty_or(body.version.as_deref(), "0.0.0");
    let author = non_empty_or(body.author.as_deref(), "unknown");
    let allowed_tools = tools_to_json(&body.allowed_tools);

    // 同名检查（同租户下 name 唯一）
    let existing = AgentSkillEntity::find()
        .filter(agent_skill::Column::TenantId.eq(auth.tenant_id))
        .filter(agent_skill::Column::Name.eq(&body.name))
        .filter(agent_skill::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?;
    if existing.is_some() {
        return Err(ApiError::Validation(format!(
            "技能 '{}' 已存在（同租户下 name 唯一）",
            body.name
        )));
    }

    // base_dir 校验：须为 preview 落盘的技能目录，落在本租户 skills 作用域内、目录名与 name 一致
    let tenant_scope = PathBuf::from(&state.skills_dir).join(auth.tenant_id.to_string());
    let base_dir = validate_base_dir(&body.base_dir, &tenant_scope, &body.name)?;

    let active = agent_skill::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        name: Set(body.name.clone()),
        description: Set(body.description.clone()),
        base_dir: Set(base_dir.to_string_lossy().into_owned()),
        source: Set("tenant".into()),
        trust_level: Set(trust_level),
        version: Set(version),
        author: Set(author),
        enabled: Set(true),
        owner_user_id: Set(auth.user_id),
        visibility: Set(visibility),
        allowed_tools: Set(allowed_tools),
        ..Default::default()
    };
    let model = operator::insert(&state.db, active).await?;
    tracing::info!(
        skill = %body.name,
        tenant = auth.tenant_id,
        "技能创建成功"
    );
    Ok(model_to_dto(&model))
}

/// 更新技能元数据（PUT /skill/{id}；改 name 时同步重命名技能目录）
async fn update_skill(
    state: AppState,
    req: Req<SkillUpdateRequest, NoQuery>,
) -> Result<SkillApiDTO, ApiError> {
    let auth = req.auth()?;
    let path: IdPath = req.path()?;
    let body = req.body();
    let id = path.id;

    let model = reader::one(
        &state.db,
        AgentSkillEntity::find_by_id(id).filter(agent_skill::Column::DeletedAt.is_null()),
    )
    .await?
    .ok_or_else(|| ApiError::NotFound(format!("技能 {} 不存在", id)))?;

    // 租户 + owner 隔离（对齐 set_skill_visibility）
    if model.tenant_id != auth.tenant_id && model.tenant_id != 0 {
        return Err(ApiError::Forbidden(format!("技能 {} 不属于当前租户", id)));
    }
    if model.owner_user_id != 0 && model.owner_user_id != auth.user_id {
        return Err(ApiError::Forbidden(format!(
            "技能 {} 非本人所有，无权修改",
            id
        )));
    }

    let mut active: agent_skill::ActiveModel = model.clone().into();

    // ── name / base_dir 处理 ──
    // 1) 若 name 变更：校验合法性 + 同租户同名检查，得到最终 name（name_changed=true）
    let mut name_changed = false;
    let final_name = match body.name.as_deref().map(str::trim) {
        Some(n) if !n.is_empty() && n != model.name => {
            validate_skill_name(n).map_err(ApiError::Validation)?;
            let clash = AgentSkillEntity::find()
                .filter(agent_skill::Column::TenantId.eq(model.tenant_id))
                .filter(agent_skill::Column::Name.eq(n))
                .filter(agent_skill::Column::Id.ne(model.id))
                .filter(agent_skill::Column::DeletedAt.is_null())
                .one(&state.db)
                .await?;
            if clash.is_some() {
                return Err(ApiError::Validation(format!(
                    "技能 '{}' 已存在（同租户下 name 唯一）",
                    n
                )));
            }
            name_changed = true;
            n.to_string()
        }
        _ => model.name.clone(),
    };

    // 2) 目录定向：
    //    - 若前端传入 base_dir（来自 preview 的落盘目录，preview 已把文件写到该处）：则以传入值为准，
    //      改名时清除旧的 stale 目录；base_dir 既可复用 create/update 同款校验，保证"按要求传值就能保 base_dir 不乱"。
    //    - 否则（纯元数据变更）：按既有逻辑，改名时重命名目录。
    if let Some(bd) = &body.base_dir {
        let tenant_scope = PathBuf::from(&state.skills_dir).join(model.tenant_id.to_string());
        let base_dir = validate_base_dir(bd, &tenant_scope, &final_name)?;
        if name_changed {
            let old_dir = PathBuf::from(&model.base_dir);
            if old_dir.is_dir() && old_dir != base_dir {
                tokio::fs::remove_dir_all(&old_dir).await.map_err(|e| {
                    ApiError::Internal(anyhow::anyhow!("清除旧技能目录失败: {old_dir:?}: {e}"))
                })?;
            }
        }
        active.base_dir = Set(base_dir.to_string_lossy().into_owned());
    } else if name_changed {
        let old_dir = PathBuf::from(&model.base_dir);
        let tenant_scope = PathBuf::from(&state.skills_dir).join(model.tenant_id.to_string());
        let new_dir = tenant_scope.join(&final_name);
        if old_dir.exists() {
            tokio::fs::rename(&old_dir, &new_dir).await.map_err(|e| {
                ApiError::Internal(anyhow::anyhow!("技能目录重命名失败: {old_dir:?} → {new_dir:?}: {e}"))
            })?;
        } else {
            tokio::fs::create_dir_all(&new_dir).await.map_err(|e| {
                ApiError::Internal(anyhow::anyhow!("创建技能目录失败: {new_dir:?}: {e}"))
            })?;
        }
        active.base_dir = Set(new_dir.to_string_lossy().into_owned());
    }
    if name_changed {
        active.name = Set(final_name);
    }

    if let Some(d) = &body.description {
        if d.trim().is_empty() {
            return Err(ApiError::Validation("description 不能为空".into()));
        }
        if d.len() > 1024 {
            return Err(ApiError::Validation(format!(
                "description 超过 1024 字符（{}）",
                d.len()
            )));
        }
        active.description = Set(d.clone());
    }
    if let Some(t) = &body.trust_level {
        active.trust_level = Set(resolve_trust_level(Some(t))?);
    }
    if let Some(v) = body.version.as_deref() {
        if !v.trim().is_empty() {
            active.version = Set(v.trim().to_string());
        }
    }
    if let Some(v) = body.author.as_deref() {
        if !v.trim().is_empty() {
            active.author = Set(v.trim().to_string());
        }
    }
    if let Some(v) = &body.visibility {
        active.visibility = Set(resolve_visibility(Some(v))?);
    }
    if let Some(tools) = &body.allowed_tools {
        active.allowed_tools = Set(tools_to_json(&Some(tools.clone())));
    }

    let updated = operator::update(&state.db, active).await?;
    Ok(model_to_dto(&updated))
}

// ── 独立 axum handler（上传）──
//
// upload 为 multipart/form-data，超出 Endpoint 的 `Body: DeserializeOwned` 约束，
// 故保留独立 axum handler，在 router.rs 中手动注册路由。
// enable / disable / visibility / create / update 均已回归 Endpoint 框架。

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

/// 预览解析技能（POST /skill/preview, multipart/form-data）
///
/// 复用上传 zip 的解析流程：解压 → 校验（尺寸/条目/路径穿越/扩展名白名单）→ 定位 SKILL.md
/// → 解析 frontmatter（name/description/version/author/allowed-tools）→ 将 zip 内文件
/// **直接落盘**到 `{skills_dir}/{tenant_id}/{name}/`。不写 DB、不入队；仅清理 staging 临时 zip，
/// 保留落盘的技能文件。返回 [`SkillPreviewResponse`]（含 `base_dir`）供前端回填输入组件，
/// 用户二次编辑确认后把 `base_dir` 带回 POST /skill/create 落库（免二次解析）。
pub async fn preview_skill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    mut multipart: Multipart,
) -> Result<Json<SkillPreviewResponse>, ApiError> {
    // 1. 消费 multipart：zip 文件 + 可选 update_skill_id 文本字段
    let mut zip_bytes: Option<Bytes> = None;
    let mut update_skill_id: Option<String> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::Validation(format!("multipart 解析失败: {e}")))?
    {
        if field.file_name().unwrap_or_default().is_empty() {
            // 无文件名的字段视为表单文本字段
            if field.name() == Some("update_skill_id") {
                let v = field.text().await.map_err(|e| {
                    ApiError::Validation(format!("读取 update_skill_id 失败: {e}"))
                })?;
                if !v.trim().is_empty() {
                    update_skill_id = Some(v.trim().to_string());
                }
            }
            continue;
        }
        let filename = field.file_name().unwrap_or_default().to_string();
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
    }
    let zip_bytes = zip_bytes.ok_or_else(|| {
        ApiError::Validation("缺少技能压缩包（file 字段，须为 .zip）".into())
    })?;

    let preview = parse_zip_preview(&state, auth.tenant_id, zip_bytes, update_skill_id.is_some()).await?;
    Ok(Json(preview))
}

/// 在 staging 中转解析 zip → 将文件直接落盘到 `{skills_dir}/{tenant_id}/{name}/` 并返回 base_dir。
///
/// 上传 zip 先落盘 staging（zip 文件需文件句柄解压），解析出的技能文件直接写技能目录；
/// 解析完成后仅清理 staging 临时 zip，**保留**落盘到技能目录的文件，供 create 以 base_dir 落库（免二次解析）。
/// 已知缺陷：若用户最终不确认创建，会残留未登记的技能文件在 skills 目录（见 api-contract 技能节）。
async fn parse_zip_preview(
    state: &AppState,
    tenant_id: i64,
    zip_bytes: Bytes,
    overwrite: bool,
) -> Result<SkillPreviewResponse, ApiError> {
    let staging_dir = PathBuf::from(&state.skill_import_staging);
    tokio::fs::create_dir_all(&staging_dir).await.map_err(|e| {
        ApiError::Internal(anyhow::anyhow!("创建 staging 目录失败: {staging_dir:?}: {e}"))
    })?;
    let job_id = base::next_id();
    let zip_path = staging_dir.join(format!("preview-{job_id}.zip"));
    if let Err(e) = tokio::fs::write(&zip_path, &zip_bytes).await {
        return Err(ApiError::Internal(anyhow::anyhow!("写入 zip 失败: {zip_path:?}: {e}")));
    }

    let query_scope = PathBuf::from(&state.skills_dir).join(tenant_id.to_string());
    let zip_path_c = zip_path.clone();
    let result = tokio::task::spawn_blocking(move || {
        extract_zip_to_skill(&zip_path_c, &query_scope, overwrite)
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("预览解析任务被取消: {e}")));

    // 清理 staging 临时 zip（保留已落盘到技能目录的文件）
    let _ = tokio::fs::remove_file(&zip_path).await;

    result?.map_err(|e| ApiError::Validation(format!("zip 解析失败: {e}")))
}

/// zip 解压预览（阻塞执行，spawn_blocking 内调用）：遍历条目 → 安全校验 → 读取 SKILL.md →
/// 解析 frontmatter → 将 zip 内文件**直接写入** `{skills_dir}/{tenant_id}/{name}/`，返回回填字段与 base_dir。
///
/// 目标目录已存在（冲突）时：`overwrite=true`（预览携带 update_skill_id）则先删后写覆盖，
/// 否则报错提示先更新或删除旧技能。解压/校验失败时会回收（删除）本次已创建的目标目录，
/// 避免残留半成品文件；解析成功则保留文件并返回 base_dir。
pub(crate) fn extract_zip_to_skill(
    zip_path: &Path,
    tenant_scope: &Path,
    overwrite: bool,
) -> anyhow::Result<SkillPreviewResponse> {
    let file = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;

    if archive.len() > PREVIEW_MAX_ENTRIES {
        anyhow::bail!("zip 条目数超限（{}/{}）", archive.len(), PREVIEW_MAX_ENTRIES);
    }

    // 先定位 SKILL.md 并解析 frontmatter，拿到合法 name 作为目录名；
    // 记录 SKILL.md 的清洗后相对路径，用于剥离顶层与技能同名的包装目录（ADR-039 / worker 同款约定）。
    let mut skill_md_size = 0u64;
    let mut skill_md_rel: Option<String> = None;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let raw_name = entry.name().to_string();
        if raw_name.ends_with('/') || should_skip_junk(&raw_name) {
            continue;
        }
        sanitize_rel_path(&raw_name).map_err(|e| anyhow::anyhow!("{e}"))?;
        let rel = PathBuf::from(raw_name.replace('\\', "/"));
        if rel.file_name().map(|f| f == "SKILL.md").unwrap_or(false) {
            skill_md_size = entry.size();
            skill_md_rel = Some(rel.to_string_lossy().into_owned());
        }
    }
    if skill_md_size == 0 {
        anyhow::bail!("压缩包中缺少 SKILL.md（技能入口文件必须存在）");
    }
    let skill_md = read_zip_entry(&mut archive, "SKILL.md")?;
    let text = String::from_utf8_lossy(&skill_md).into_owned();
    let parsed = parse_preview_frontmatter(&text)?; // 含 name 合法性校验

    // 包装目录根：SKILL.md 的父目录（如 `xlsx/SKILL.md` → `xlsx`）。SKILL.md 位于 zip 根时父目录为空，
    // 表示无包装目录，所有条目均为相对根（与 worker skill_root_from 行为一致）。
    let strip_root = skill_md_rel
        .as_deref()
        .and_then(|r| std::path::Path::new(r).parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_default();

    let base_dir = tenant_scope.join(&parsed.name);
    // 目标目录冲突处理：overwrite 则先删后写；否则报错提示先更新或删除旧技能
    if base_dir.exists() {
        if overwrite {
            std::fs::remove_dir_all(&base_dir)?;
        } else {
            anyhow::bail!(
                "技能目录已存在: {base_dir:?}；如需覆盖请携带 update_skill_id（更新），或将旧技能删除后再创建"
            );
        }
    }
    std::fs::create_dir_all(&base_dir)?;

    // 解压条目；失败时回收（删除）已创建的目标目录，避免残留半成品文件。
    // 每个条目的落盘位置 = base_dir 拼接（剥离包装目录前缀后的相对路径）。
    let extract_result = (|| -> anyhow::Result<u64> {
        let mut file_count: u64 = 0;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let raw_name = entry.name().to_string();
            // 目录项 / 元数据垃圾静默跳过
            if raw_name.ends_with('/') || should_skip_junk(&raw_name) {
                continue;
            }
            // 路径穿越清洗 + 归一化相对路径
            sanitize_rel_path(&raw_name).map_err(|e| anyhow::anyhow!("{e}"))?;
            let rel = PathBuf::from(raw_name.replace('\\', "/"));
            // 扩展名白名单
            if !is_allowed_extension(raw_name.rsplit('.').next().unwrap_or("")) {
                anyhow::bail!("不支持的文件类型: {raw_name}");
            }
            if entry.size() > PREVIEW_MAX_ENTRY_SIZE {
                anyhow::bail!("单文件过大: {raw_name}（>{PREVIEW_MAX_ENTRY_SIZE} 字节）");
            }
            // 剥离顶层包装目录前缀；不在包装目录内的条目不落盘（与 worker copy_tree 行为一致）
            let local = if strip_root.as_os_str().is_empty() {
                rel.clone()
            } else {
                match rel.strip_prefix(&strip_root) {
                    Ok(stripped) => stripped.to_path_buf(),
                    Err(_) => continue,
                }
            };
            let out = base_dir.join(&local);
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut reader = std::io::BufReader::new(&mut entry);
            let mut writer = std::io::BufWriter::new(std::fs::File::create(&out)?);
            std::io::copy(&mut reader, &mut writer)?;
            file_count += 1;
        }
        Ok(file_count)
    })();

    let file_count = match extract_result {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&base_dir);
            return Err(e);
        }
    };

    Ok(SkillPreviewResponse {
        name: parsed.name,
        description: parsed.description,
        version: parsed.version,
        author: parsed.author,
        trust_level: "medium".into(),
        visibility: "tenant".into(),
        allowed_tools: parsed.allowed_tools,
        file_count,
        base_dir: base_dir.to_string_lossy().into_owned(),
    })
}

/// 从 zip 中按文件名读取单个条目内容（用于 SKILL.md 前置解析，只读不落盘）
fn read_zip_entry(archive: &mut zip::ZipArchive<std::fs::File>, file_name: &str) -> std::io::Result<Vec<u8>> {
    let mut found: Option<Vec<u8>> = None;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let raw_name = entry.name().to_string();
        if raw_name.ends_with('/') || should_skip_junk(&raw_name) {
            continue;
        }
        let is_skill_md = std::path::Path::new(&raw_name)
            .file_name()
            .map(|f| f == file_name)
            .unwrap_or(false);
        if is_skill_md && entry.size() <= PREVIEW_MAX_ENTRY_SIZE {
            let mut buf = Vec::with_capacity(entry.size() as usize);
            std::io::copy(&mut entry, &mut buf)?;
            found = Some(buf);
        }
    }
    found.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "missing file"))
}

/// zip 元数据垃圾判定（与 worker/skill_import::should_skip 同规则）
fn should_skip_junk(raw_name: &str) -> bool {
    if raw_name.starts_with("__MACOSX/") {
        return true;
    }
    if let Some(f) = std::path::Path::new(raw_name).file_name() {
        if f.to_string_lossy().starts_with("._") {
            return true;
        }
    }
    false
}

/// 清理文件相对路径，防止路径穿越（`../` / 绝对路径）
fn sanitize_rel_path(filename: &str) -> Result<(), String> {
    let path = Path::new(filename);
    if path.is_absolute() {
        return Err(format!("不允许绝对路径: {filename}"));
    }
    for component in path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err(format!("不安全的文件路径: {filename}")),
        }
    }
    Ok(())
}

/// 扩展名是否在白名单内
fn is_allowed_extension(ext: &str) -> bool {
    ALLOWED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
}

/// frontmatter 原始字段（预览解析用，仅取回填所需子集）
#[derive(Deserialize)]
struct PreviewFrontmatter {
    name: Option<String>,
    description: Option<String>,
    #[serde(default)]
    metadata: Option<std::collections::HashMap<String, serde_yml::Value>>,
    #[serde(default, rename = "allowed-tools")]
    allowed_tools: Option<String>,
}

/// SKILL.md 预览解析结果
pub(crate) struct ParsedPreview {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) version: String,
    pub(crate) author: String,
    pub(crate) allowed_tools: Option<Vec<String>>,
}

/// 从 SKILL.md 内容解析 frontmatter（name/description/version/author/allowed-tools）
pub(crate) fn parse_preview_frontmatter(content: &str) -> anyhow::Result<ParsedPreview> {
    let trimmed = content.trim_start();
    let rest = trimmed
        .strip_prefix("---")
        .ok_or_else(|| anyhow::anyhow!("SKILL.md 未以 --- 开头"))?;
    let end = rest
        .find("\n---")
        .ok_or_else(|| anyhow::anyhow!("SKILL.md frontmatter 未闭合（缺少结束 ---）"))?;
    let yaml_block = &rest[..end];
    let raw: PreviewFrontmatter = serde_yml::from_str(yaml_block)?;

    let name = raw
        .name
        .ok_or_else(|| anyhow::anyhow!("frontmatter 缺少必需字段 name"))?;
    validate_skill_name(&name).map_err(|e| anyhow::anyhow!(e))?;
    let description = raw.description.unwrap_or_default();

    let (version, author) = match &raw.metadata {
        Some(m) => (
            m.get("version")
                .map(|v| v.to_string().trim_matches('"').to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "0.0.0".into()),
            m.get("author")
                .map(|v| v.to_string().trim_matches('"').to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".into()),
        ),
        None => ("0.0.0".into(), "unknown".into()),
    };

    let allowed_tools = raw
        .allowed_tools
        .as_deref()
        .map(|s| {
            s.split_whitespace()
                .map(|t| t.trim_matches('"').to_string())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());

    Ok(ParsedPreview {
        name,
        description,
        version,
        author,
        allowed_tools,
    })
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

/// skill 名称合法性校验（对齐 agentskills.io 规范：1-64、小写字母数字+连字符、
/// 不首尾/连续连字符）——gateway 层自包含，避免跨层引用 worker/agent 的解析逻辑。
pub(crate) fn validate_skill_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("name 不能为空".into());
    }
    if name.len() > 64 {
        return Err(format!("name 超过 64 字符（{}）", name.len()));
    }
    let ok = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !ok {
        return Err("name 仅允许小写字母、数字与连字符".into());
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err("name 不能以连字符开头或结尾".into());
    }
    if name.contains("--") {
        return Err("name 不能包含连续连字符".into());
    }
    Ok(())
}

/// 解析信任级：仅接受 high / medium / low，缺省 medium（tenant 来源）。
pub(crate) fn resolve_trust_level(v: Option<&str>) -> Result<String, ApiError> {
    match v.unwrap_or("medium") {
        "high" | "medium" | "low" => Ok(v.unwrap_or("medium").to_string()),
        other => Err(ApiError::Validation(format!(
            "无效的信任级: {other}（可选 high / medium / low）"
        ))),
    }
}

/// 校验并归一化技能 base_dir（create / update 共用）。
///
/// base_dir 的既有约定为**相对路径** `{skills_dir}/{tenant_id}/{name}`（ADR-039 / worker 落库，
/// 运行时 `activate_skill`/`resolve_skill_root` 将其解释为「相对进程 cwd」，
/// `skills_dir` 默认是相对路径，preview 返回的即为该相对路径）。
/// 因此**不做绝对路径要求**（前端按 preview 返回值原样传即自洽）；仅要求：
/// 位于本租户 skills 作用域内、恰好为 `{skills_dir}/{tenant_id}/{name}`（杜绝嵌套/穿越）、目录已存在。
pub(crate) fn validate_base_dir(
    base_dir: &str,
    tenant_scope: &Path,
    name: &str,
) -> Result<PathBuf, ApiError> {
    let raw = Path::new(base_dir);
    if base_dir.is_empty() {
        return Err(ApiError::Validation("base_dir 不能为空".into()));
    }
    let rel = raw.strip_prefix(tenant_scope).map_err(|_| {
        ApiError::Validation("base_dir 不在本租户技能目录下".into())
    })?;
    // rel 必须恰好为 `{name}` 单层（既非更深嵌套，也不含 . / .. 穿越）
    let rel_ok = rel.components().count() == 1
        && rel.file_name().map(|f| f.to_string_lossy()) == Some(name.into());
    if !rel_ok {
        return Err(ApiError::Validation(
            "base_dir 目录名必须与技能 name 一致（形如 skills/{tenant_id}/{name}）".into(),
        ));
    }
    if !raw.is_dir() {
        return Err(ApiError::Validation(
            "base_dir 指向的目录不存在（请先调用技能预览/上传以落盘文件）".into(),
        ));
    }
    Ok(raw.to_path_buf())
}

/// 解析可见性：仅接受 private / tenant / global，缺省 tenant。
pub(crate) fn resolve_visibility(v: Option<&str>) -> Result<String, ApiError> {
    let sv = v.unwrap_or("tenant");
    Visibility::from_db_str(sv)
        .map(|_| sv.to_string())
        .ok_or_else(|| ApiError::Validation(format!("无效的可见性: {sv}（可选 private / tenant / global）")))
}

/// 取非空字符串，否则回退默认值
fn non_empty_or(v: Option<&str>, default: &str) -> String {
    v.map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or(default).to_string()
}

/// Vec<String> → Option<JSON 数组>（空列表归一为 None，即未声明白名单）
pub(crate) fn tools_to_json(tools: &Option<Vec<String>>) -> Option<serde_json::Value> {
    let v = tools.as_ref()?;
    if v.is_empty() {
        return None;
    }
    Some(serde_json::Value::Array(
        v.iter().map(|s| serde_json::Value::String(s.clone())).collect(),
    ))
}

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
        allowed_tools: m
            .allowed_tools
            .as_ref()
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            }),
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
