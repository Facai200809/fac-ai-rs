//! Worker 侧 skill 导入消费——PG 队列 claim + zip 解压 + 安全校验 + 落库。
//!
//! 对应契约：spec/api-contract.md（skill 导入异步）、spec/database-contract.md（skill_import_jobs）。
//! Gateway 上传仅做 .zip 校验 + 落盘 + 入队（立即返回 job_id），
//! 本模块在 worker 后台消费：解压 → 校验（尺寸/条目/路径穿越/扩展名白名单）→
//! 定位 SKILL.md → 解析 frontmatter → 同名检查 → 写入 {skills_dir}/{name}/ 并插 agent_skills，
//! 最终标记 completed（带结果）/ failed（带错误），并清理 staging。
//!
//! 依赖方向红线：worker 不 import gateway；解析/校验逻辑全部置于本 worker 层。

use std::path::{Component, Path, PathBuf};

use sea_orm::entity::prelude::*;
use sea_orm::{ConnectionTrait, DatabaseConnection, Set};
use zip::ZipArchive;

use crate::shared::config::loader::AppConfig;
use crate::shared::db::operator;
use crate::shared::models::agent::agent_skill;
use crate::shared::models::agent::skill_import_job;
use crate::shared::models::base;
use crate::shared::schema::agent::Visibility;

/// 解压条目数上限（zip-bomb 防护）
const MAX_ENTRIES: usize = 1000;
/// 解压后总大小上限（200MB）
const MAX_TOTAL_SIZE: u64 = 200 * 1024 * 1024;
/// 单文件解压大小上限（50MB）
const MAX_ENTRY_SIZE: u64 = 50 * 1024 * 1024;
/// stale 判定阈值（秒）——超过此长时的 claimed 视为僵尸
const STALE_THRESHOLD_SECS: i64 = 1800;

/// 上传文件扩展名白名单
const ALLOWED_EXTENSIONS: &[&str] = &[
    "md", "json", "xls", "xlsx", "ppt", "pptx", "doc", "docx", "ts", "html",
    "py", "sh", "swift", "tsx", "xsd",
];

/// 静默跳过条目（元数据垃圾，不拒绝，不写入）
/// 匹配规则：
/// - 全路径以 `__MACOSX/` 开头 → 全目录静默跳过
/// - 文件名以 `._` 开头 → AppleDouble 资源分支，静默跳过
pub(crate) fn should_skip(raw_name: &str) -> bool {
    if raw_name.starts_with("__MACOSX/") {
        return true;
    }
    if let Some(file_name) = std::path::Path::new(raw_name).file_name() {
        if file_name.to_string_lossy().starts_with("._") {
            return true;
        }
    }
    false
}

// ════════════════════════════════════════════════════════════════
// PG 队列操作（镜像 agent_run_jobs 范式）
// ════════════════════════════════════════════════════════════════

/// 原子 claim 一条 pending skill 导入 job（FOR UPDATE SKIP LOCKED）
pub async fn claim_pending_skill_import(
    db: &DatabaseConnection,
) -> anyhow::Result<Option<skill_import_job::Model>> {
    let now = base::now_millis();
    let sql = r#"
        UPDATE skill_import_jobs
        SET status = 'claimed', claimed_at = $1, updated_at = $1
        WHERE id = (
            SELECT id FROM skill_import_jobs
            WHERE status = 'pending' AND deleted_at IS NULL
            ORDER BY created_at ASC
            LIMIT 1 FOR UPDATE SKIP LOCKED
        )
        RETURNING *
    "#;
    let stmt = sea_orm::Statement::from_sql_and_values(
        db.get_database_backend(),
        sql,
        [now.into()],
    );
    let result = db.query_one_raw(stmt).await?;
    match result {
        Some(row) => {
            let model: skill_import_job::Model =
                sea_orm::FromQueryResult::from_query_result(&row, "")?;
            tracing::info!(job_id = model.id, "已 claim skill 导入 job");
            Ok(Some(model))
        }
        None => Ok(None),
    }
}

/// 标记 skill 导入 job 完成（带成功结果）
pub async fn complete_skill_import(
    db: &DatabaseConnection,
    job_id: i64,
    skill_name: &str,
    file_count: i64,
) -> anyhow::Result<()> {
    let now = base::now_millis();
    skill_import_job::Entity::update_many()
        .col_expr(skill_import_job::Column::Status, Expr::value("completed"))
        .col_expr(skill_import_job::Column::SkillName, Expr::value(skill_name))
        .col_expr(skill_import_job::Column::FileCount, Expr::value(file_count))
        .col_expr(skill_import_job::Column::CompletedAt, Expr::value(now))
        .col_expr(skill_import_job::Column::UpdatedAt, Expr::value(now))
        .filter(skill_import_job::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}

/// 标记 skill 导入 job 失败
pub async fn fail_skill_import(
    db: &DatabaseConnection,
    job_id: i64,
    error_message: &str,
) -> anyhow::Result<()> {
    let now = base::now_millis();
    skill_import_job::Entity::update_many()
        .col_expr(skill_import_job::Column::Status, Expr::value("failed"))
        .col_expr(skill_import_job::Column::ErrorMessage, Expr::value(error_message))
        .col_expr(skill_import_job::Column::CompletedAt, Expr::value(now))
        .col_expr(skill_import_job::Column::UpdatedAt, Expr::value(now))
        .filter(skill_import_job::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}

/// 启动时重置 stale skill 导入 job：`status='claimed'` 且超时 → failed
pub async fn reset_stale_skill_import(db: &DatabaseConnection) -> anyhow::Result<u64> {
    let now = base::now_millis();
    let cutoff = now - STALE_THRESHOLD_SECS * 1000;
    let res = skill_import_job::Entity::update_many()
        .col_expr(skill_import_job::Column::Status, Expr::value("failed"))
        .col_expr(
            skill_import_job::Column::ErrorMessage,
            Expr::value("worker 重启自动恢复"),
        )
        .col_expr(skill_import_job::Column::UpdatedAt, Expr::value(now))
        .filter(skill_import_job::Column::Status.eq("claimed"))
        .filter(skill_import_job::Column::ClaimedAt.lt(cutoff))
        .filter(skill_import_job::Column::DeletedAt.is_null())
        .exec(db)
        .await?;
    Ok(res.rows_affected)
}

// ════════════════════════════════════════════════════════════════
// 执行入口
// ════════════════════════════════════════════════════════════════

/// 执行单个 skill 导入 job（worker 主循环 spawn 的入口，返回后必然已标记完成/失败）
pub async fn execute_skill_import(
    cfg: &AppConfig,
    db: &DatabaseConnection,
    job: skill_import_job::Model,
) {
    let job_id = job.id;
    tracing::info!(job_id, tenant_id = job.tenant_id, "开始执行 skill 导入");

    let result = execute_skill_import_inner(cfg, db, &job).await;

    match &result {
        Ok((name, file_count)) => {
            if let Err(e) = complete_skill_import(db, job_id, name, *file_count).await {
                tracing::error!(job_id, error = %e, "标记 skill 导入 completed 失败");
            }
            tracing::info!(job_id, skill = %name, file_count, "skill 导入完成");
        }
        Err(e) => {
            let msg = format!("{e:#}");
            if let Err(e2) = fail_skill_import(db, job_id, &msg).await {
                tracing::error!(job_id, error = %e2, "标记 skill 导入 failed 失败");
            }
            tracing::error!(job_id, error = %msg, "skill 导入失败");
        }
    }

    cleanup_staging(cfg, &job).await;
}

/// 导入内联逻辑：解压 → 校验 → 发布落库，返回 (skill name, 文件数)
async fn execute_skill_import_inner(
    cfg: &AppConfig,
    db: &DatabaseConnection,
    job: &skill_import_job::Model,
) -> anyhow::Result<(String, i64)> {
    // 1. 解压（同步 zip API，spawn_blocking 避免阻塞 worker）；返回工作站目录 + SKILL.md 相对路径
    let extracted = extract_zip(cfg, job).await?;

    // 2. 读取 SKILL.md 并解析 frontmatter
    let skill_md_path = extracted.workspace.join(&extracted.skill_md_rel);
    let content = std::fs::read(&skill_md_path)?;
    let text = String::from_utf8_lossy(&content).into_owned();
    let parsed = parse_frontmatter(&text)
        .map_err(|e| anyhow::anyhow!("SKILL.md frontmatter 解析失败: {e}"))?;

    // 3. 校验 skill name
    validate_skill_name(&parsed.name)
        .map_err(|e| anyhow::anyhow!("skill name 不合法: {e}"))?;

    // 4. 同名检查（同租户下 name 唯一）
    let existing = agent_skill::Entity::find()
        .filter(agent_skill::Column::TenantId.eq(job.tenant_id))
        .filter(agent_skill::Column::Name.eq(&parsed.name))
        .filter(agent_skill::Column::DeletedAt.is_null())
        .one(db)
        .await?;
    if existing.is_some() {
        anyhow::bail!("技能 '{}' 已存在（同租户下 name 唯一）", parsed.name);
    }

    // 5. 发布：把 SKILL.md 所在目录（剥掉 zip 外层包装目录）复制到 {skills_dir}/{tenant_id}/{name}/ 并落库。
    //    很多技能 zip 顶层带一个与技能同名的包装目录（如 pptx/SKILL.md），若整棵复制会把
    //    包装目录带进来，导致 {skills_dir}/.../{name}/SKILL.md 不存在（激活/脚本定位失败）。
    //    因此只从 SKILL.md 的父目录起复制：SKILL.md 位于 zip 根时父目录即 staging 工作区，
    //    行为与旧逻辑一致。
    //    落盘按租户分目录（ADR-039）：租户 skill 存 {skills_dir}/{tenant_id}/{name}，
    //    跨租户同名互不冲突；base_dir 同步写入该绝对子路径，装配/激活/脚本定位均跟随。
    let skills_dir = PathBuf::from(&cfg.agent.skills_dir);
    let tenant_scope = skills_dir.join(job.tenant_id.to_string());
    tokio::fs::create_dir_all(&tenant_scope).await?;
    let target = tenant_scope.join(&parsed.name);
    if target.exists() {
        anyhow::bail!("目标目录已存在: {}", target.display());
    }
    let skill_root = skill_root_from(&extracted.workspace, &extracted.skill_md_rel);
    copy_tree(&skill_root, &target).await?;

    let description = job
        .description
        .clone()
        .filter(|d| !d.trim().is_empty())
        .unwrap_or(parsed.description);

    let active = agent_skill::ActiveModel {
        tenant_id: Set(job.tenant_id),
        name: Set(parsed.name.clone()),
        description: Set(description.clone()),
        base_dir: Set(target.to_string_lossy().into_owned()),
        source: Set("tenant".into()),
        trust_level: Set("medium".into()),
        version: Set(parsed.version.clone()),
        author: Set(parsed.author.clone()),
        enabled: Set(true),
        owner_user_id: Set(job.user_id),
        visibility: Set(Visibility::Tenant.to_db_str().to_string()),
        ..Default::default()
    };
    operator::insert(db, active).await?;

    Ok((parsed.name, extracted.entries.len() as i64))
}

/// 清理 staging：删除已上传 zip 与解压工作区（失败仅记 warn，不阻断流程）
async fn cleanup_staging(cfg: &AppConfig, job: &skill_import_job::Model) {
    let staging = PathBuf::from(&cfg.agent.skill_import_staging);
    let zip_path = PathBuf::from(&job.staging_zip_path);
    let workspace = staging.join(format!("{}.x", job.id));
    for (p, is_dir) in [(zip_path, false), (workspace, true)] {
        if !p.exists() {
            continue;
        }
        let r = if is_dir {
            tokio::fs::remove_dir_all(&p).await
        } else {
            tokio::fs::remove_file(&p).await
        };
        if let Err(e) = r {
            tracing::warn!(path = %p.display(), error = %e, "清理 staging 失败，文件可后续手工清理");
        }
    }
}

// ════════════════════════════════════════════════════════════════
// 解压（同步，spawn_blocking 内执行）
// ════════════════════════════════════════════════════════════════

/// 解压结果：工作站目录 + SKILL.md 相对路径 + 已落盘文件相对路径列表
struct Extracted {
    workspace: PathBuf,
    skill_md_rel: String,
    entries: Vec<String>,
}

/// 由 staging 工作区与 SKILL.md 相对路径推导技能真实根目录。
///
/// 多数技能 zip 顶层带一个与技能同名的包装目录（如 `pptx/SKILL.md`），发布时应把
/// 包装目录剥掉，只发布 SKILL.md 所在目录；SKILL.md 位于 zip 根（`SKILL.md`）时
/// 父目录即工作区本身，行为与旧逻辑一致。
pub(crate) fn skill_root_from(workspace: &Path, skill_md_rel: &str) -> PathBuf {
    workspace
        .join(skill_md_rel)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| workspace.to_path_buf())
}

/// 在 staging 下解压 zip 到 `{staging}/{job_id}.x/`，做 zip-bomb 防护与白名单校验
async fn extract_zip(cfg: &AppConfig, job: &skill_import_job::Model) -> anyhow::Result<Extracted> {
    let staging = PathBuf::from(&cfg.agent.skill_import_staging);
    let zip_path = PathBuf::from(&job.staging_zip_path);
    let workspace = staging.join(format!("{}.x", job.id));

    let (zip_path_c, workspace_c) = (zip_path.clone(), workspace.clone());
    let job_id = job.id;
    let extracted = tokio::task::spawn_blocking(move || {
        extract_zip_blocking(&zip_path_c, &workspace_c, job_id)
    })
    .await
    .map_err(|e| anyhow::anyhow!("解压任务被取消: {e}"))??;
    Ok(extracted)
}

fn extract_zip_blocking(
    zip_path: &Path,
    workspace: &Path,
    job_id: i64,
) -> anyhow::Result<Extracted> {
    let file = std::fs::File::open(zip_path)?;
    let mut archive = ZipArchive::new(file)?;

    if archive.len() > MAX_ENTRIES {
        anyhow::bail!("zip 条目数超限（{}/{MAX_ENTRIES}）", archive.len());
    }

    std::fs::create_dir_all(workspace)?;
    let mut total_size: u64 = 0;
    let mut entries: Vec<String> = Vec::new();
    let mut skill_md_rel: Option<String> = None;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let raw_name = entry.name().to_string();
        // 目录项跳过（以 '/' 结尾）
        if raw_name.ends_with('/') {
            continue;
        }
        // 元数据垃圾静默跳过（__MACOSX/ 目录、._ 资源分支文件）
        if should_skip(&raw_name) {
            tracing::debug!(entry = %raw_name, "跳过 zip 元数据条目（不落盘）");
            continue;
        }
        // 路径穿越 / 绝对路径清洗 + 扩展名白名单
        let rel = sanitize_relative_path(&raw_name).map_err(|e| anyhow::anyhow!("{e}"))?;
        if !is_allowed_extension(&raw_name) {
            anyhow::bail!("不支持的文件类型: {raw_name}");
        }
        if entry.size() > MAX_ENTRY_SIZE {
            anyhow::bail!("单文件过大: {raw_name}（>{MAX_ENTRY_SIZE} 字节）");
        }
        total_size += entry.size();
        if total_size > MAX_TOTAL_SIZE {
            anyhow::bail!("解压总大小超限（>{MAX_TOTAL_SIZE} 字节）");
        }

        // 统一按普通文件落盘（免疫 symlink 攻击）
        let out_path = workspace.join(&rel);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out)?;

        let rel_str = rel.to_string_lossy().into_owned();
        if rel.file_name().map(|f| f == "SKILL.md").unwrap_or(false) {
            skill_md_rel = Some(rel_str.clone());
        }
        entries.push(rel_str);
    }

    let skill_md_rel = skill_md_rel
        .ok_or_else(|| anyhow::anyhow!("压缩包中缺少 SKILL.md（技能入口文件必须存在）"))?;

    tracing::info!(job_id, entries = entries.len(), "zip 解压完成");
    Ok(Extracted {
        workspace: workspace.to_path_buf(),
        skill_md_rel,
        entries,
    })
}

// ════════════════════════════════════════════════════════════════
// 校验 & frontmatter（自 gateway 迁移，含 serde_yml 解析）
// ════════════════════════════════════════════════════════════════

/// 解析后的 frontmatter 子集
pub(crate) struct ParsedFrontmatter {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) version: String,
    pub(crate) author: String,
}

/// frontmatter 原始字段（serde_yml 反序列化目标）
#[derive(serde::Deserialize)]
struct RawFrontmatter {
    name: Option<String>,
    description: Option<String>,
    #[serde(default)]
    metadata: Option<std::collections::HashMap<String, serde_yml::Value>>,
}

/// 从 SKILL.md 内容解析 frontmatter（提取 name/description/version/author）
pub(crate) fn parse_frontmatter(content: &str) -> anyhow::Result<ParsedFrontmatter> {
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
pub(crate) fn validate_skill_name(name: &str) -> Result<(), String> {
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
pub(crate) fn is_allowed_extension(filename: &str) -> bool {
    std::path::Path::new(filename)
        .extension()
        .map(|ext| {
            ALLOWED_EXTENSIONS.contains(&ext.to_string_lossy().to_ascii_lowercase().as_str())
        })
        .unwrap_or(false)
}

/// 清理文件相对路径，防止路径穿越（`../` / 绝对路径）
pub(crate) fn sanitize_relative_path(filename: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(filename);
    if path.is_absolute() {
        return Err(format!("不允许绝对路径: {filename}"));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(c) => normalized.push(c),
            Component::CurDir => {}
            _ => {
                return Err(format!("不安全的文件路径: {filename}"));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(format!("空文件路径: {filename}"));
    }
    Ok(normalized)
}

/// 递归复制目录树（跨设备安全，发布用；迭代实现避免 async 递归膨胀）
async fn copy_tree(src: &Path, dst: &Path) -> anyhow::Result<()> {
    let mut stack: Vec<(PathBuf, PathBuf)> = vec![(src.to_path_buf(), dst.to_path_buf())];
    while let Some((from_dir, to_dir)) = stack.pop() {
        tokio::fs::create_dir_all(&to_dir).await?;
        let mut rd = tokio::fs::read_dir(&from_dir).await?;
        while let Some(e) = rd.next_entry().await? {
            let file_type = e.file_type().await?;
            let from = e.path();
            let to = to_dir.join(e.file_name());
            if file_type.is_dir() {
                stack.push((from, to));
            } else if file_type.is_file() {
                tokio::fs::copy(&from, &to).await?;
            }
        }
    }
    Ok(())
}
