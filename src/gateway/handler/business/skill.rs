//! Skill 管理 handler：技能的列表 / 详情 / 上传 / 删除 / 启停 / 可见性。
//!
//! list 需合并平台级记录（`tenant_id IN (auth.tenant_id, 0)`），声明式 List View
//! 仅做单值过滤，无法满足；upload 为 multipart，超出 Endpoint 的 `Body: DeserializeOwned` 约束。
//! enable / disable / visibility 均已回归 Endpoint 框架（独立 axum handler 不再需要）。
//! 仅 upload 保留为独立 axum handler，在 router.rs 中手动注册路由。

// selfcheck:ignore-coverage

use std::collections::HashMap;
use std::path::{Component, PathBuf};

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
use crate::shared::schema::common::{PaginatedResult, Pagination};
use crate::shared::schema::agent::{Visibility, VisibilityRequest};
use crate::shared::schema::skill::{SkillApiDTO, UploadSkillResponse};

/// 上传文件扩展名白名单
const ALLOWED_EXTENSIONS: &[&str] = &[
    "md", "json", "xls", "xlsx", "ppt", "pptx", "doc", "docx", "ts", "html",
];

// ── 路由组 ──

/// Skill 资源路由组。
///
/// list / detail / delete / enable / disable / visibility 通过 Endpoint 注册；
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

/// 上传技能（POST /skill/upload, multipart/form-data）
///
/// 字段：files（多个文件，SKILL.md 必须存在）+ 可选 description。
/// 流程：消费 multipart → 白名单校验 → frontmatter 解析 → 同名检查 → 写文件 → 插入 DB。
pub async fn upload_skill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    mut multipart: Multipart,
) -> Result<Json<UploadSkillResponse>, ApiError> {
    // 1. 消费 multipart 字段
    let mut files: Vec<(String, Bytes)> = Vec::new();
    let mut description_override: Option<String> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::Validation(format!("multipart 解析失败: {e}")))?
    {
        let field_name = field.name().unwrap_or_default().to_string();
        let filename = field.file_name().unwrap_or_default().to_string();

        if field_name == "description" {
            let text = field
                .text()
                .await
                .map_err(|e| ApiError::Validation(format!("读取 description 失败: {e}")))?;
            description_override = Some(text);
        } else if !filename.is_empty() {
            // 文件扩展名白名单校验
            if !is_allowed_extension(&filename) {
                return Err(ApiError::Validation(format!(
                    "不支持的文件类型: {filename}（允许: {}）",
                    ALLOWED_EXTENSIONS.join(", ")
                )));
            }
            let data = field
                .bytes()
                .await
                .map_err(|e| ApiError::Validation(format!("读取文件 {filename} 失败: {e}")))?;
            files.push((filename, data));
        }
    }

    // 2. 定位 SKILL.md
    let skill_md = files
        .iter()
        .find(|(name, _)| {
            std::path::Path::new(name)
                .file_name()
                .map(|f| f == "SKILL.md")
                .unwrap_or(false)
        })
        .ok_or_else(|| {
            ApiError::Validation("上传文件中缺少 SKILL.md（技能入口文件必须存在）".into())
        })?;

    // 3. 解析 frontmatter
    let content = String::from_utf8_lossy(&skill_md.1);
    let parsed = parse_frontmatter(&content)
        .map_err(|e| ApiError::Validation(format!("SKILL.md frontmatter 解析失败: {e}")))?;

    // 4. 校验 skill name
    if let Err(e) = validate_skill_name(&parsed.name) {
        return Err(ApiError::Validation(format!("skill name 不合法: {e}")));
    }

    // 5. 同名检查
    let existing = AgentSkillEntity::find()
        .filter(agent_skill::Column::TenantId.eq(auth.tenant_id))
        .filter(agent_skill::Column::Name.eq(&parsed.name))
        .filter(agent_skill::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?;

    if existing.is_some() {
        return Err(ApiError::Validation(format!(
            "技能 '{}' 已存在（同租户下 name 唯一）",
            parsed.name
        )));
    }

    // 6. 写文件到 {skills_dir}/{name}/
    let skill_dir = PathBuf::from(&state.skills_dir).join(&parsed.name);
    let file_count = files.len();

    for (filename, data) in &files {
        let rel_path = sanitize_relative_path(filename)?;
        let target = if std::path::Path::new(filename)
            .file_name()
            .map(|f| f == "SKILL.md")
            .unwrap_or(false)
        {
            // SKILL.md 放根目录
            skill_dir.join("SKILL.md")
        } else {
            // 其他文件按上传路径保持相对结构
            skill_dir.join(&rel_path)
        };

        // 创建父目录
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                ApiError::Internal(anyhow::anyhow!("创建目录失败: {target:?}: {e}"))
            })?;
        }

        tokio::fs::write(&target, data).await.map_err(|e| {
            ApiError::Internal(anyhow::anyhow!("写入文件失败: {target:?}: {e}"))
        })?;
    }

    // 7. 插入 DB 记录
    let description = description_override
        .filter(|d| !d.trim().is_empty())
        .unwrap_or(parsed.description);

    let active = agent_skill::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        name: Set(parsed.name.clone()),
        description: Set(description.clone()),
        base_dir: Set(skill_dir.to_string_lossy().into_owned()),
        source: Set("tenant".into()),
        trust_level: Set("medium".into()),
        version: Set(parsed.version.clone()),
        author: Set(parsed.author.clone()),
        enabled: Set(true),
        ..Default::default()
    };
    operator::insert(&state.db, active).await?;

    Ok(Json(UploadSkillResponse {
        name: parsed.name,
        description,
        file_count,
    }))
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

// ── frontmatter 解析（gateway 本地，不复用 agent 层）──

/// 解析后的 frontmatter 子集
struct ParsedFrontmatter {
    name: String,
    description: String,
    version: String,
    author: String,
}

/// frontmatter 原始字段（serde_yml 反序列化目标）
#[derive(Deserialize)]
struct RawFrontmatter {
    name: Option<String>,
    description: Option<String>,
    #[serde(default)]
    metadata: Option<HashMap<String, serde_yml::Value>>,
}

/// 从 SKILL.md 内容解析 frontmatter（提取 name/description/version/author）
///
/// gateway 不 import agent 层（依赖方向红线），故在 handler 内提供简化解析。
fn parse_frontmatter(content: &str) -> anyhow::Result<ParsedFrontmatter> {
    let trimmed = content.trim_start();
    let rest = trimmed
        .strip_prefix("---")
        .ok_or_else(|| anyhow::anyhow!("SKILL.md 未以 --- 开头"))?;

    let end = rest
        .find("\n---")
        .ok_or_else(|| anyhow::anyhow!("SKILL.md frontmatter 未闭合（缺少结束 ---）"))?;

    let yaml_block = &rest[..end];
    let raw: RawFrontmatter = serde_yml::from_str(yaml_block)?;

    let name = raw
        .name
        .ok_or_else(|| anyhow::anyhow!("frontmatter 缺少必需字段 name"))?;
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

    Ok(ParsedFrontmatter {
        name,
        description,
        version,
        author,
    })
}

/// skill name 合法性校验：1-64 字符、小写字母数字+连字符、不首尾/连续连字符
fn validate_skill_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("name 不能为空".into());
    }
    if name.len() > 64 {
        return Err(format!("name 超过 64 字符（当前 {}）", name.len()));
    }
    let valid_chars = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid_chars {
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

/// 文件扩展名白名单校验
fn is_allowed_extension(filename: &str) -> bool {
    std::path::Path::new(filename)
        .extension()
        .map(|ext| {
            ALLOWED_EXTENSIONS.contains(&ext.to_string_lossy().to_ascii_lowercase().as_str())
        })
        .unwrap_or(false)
}

/// 清理文件相对路径，防止路径穿越（`../` / 绝对路径）
fn sanitize_relative_path(filename: &str) -> Result<PathBuf, ApiError> {
    let path = PathBuf::from(filename);
    if path.is_absolute() {
        return Err(ApiError::Validation(format!(
            "不允许绝对路径: {filename}"
        )));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(c) => normalized.push(c),
            Component::CurDir => {}
            _ => {
                return Err(ApiError::Validation(format!(
                    "不安全的文件路径: {filename}"
                )));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(ApiError::Validation(format!("空文件路径: {filename}")));
    }
    Ok(normalized)
}
