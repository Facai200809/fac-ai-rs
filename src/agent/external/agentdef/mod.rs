//! Agent 定义运行时装配读取（ADR-031 §12.3）。
//!
//! - [`resolve_def`]：按 agent 绑定集解析出 `AgentDef`（绑定 skill + mcp 元数据聚合）。
//! - [`materialize_skills`]：把绑定 skill 原本（`base_dir`，可能属其他租户/owner）在每次
//!   run 拷贝进当前 conversation 沙箱 `.agents/skills/{name}/`（跟随式更新），
//!   返回以沙箱路径为 `base_dir` 的新 SkillMeta 集供 SkillManager 加载。
//!
//! 本模块只读装配，不做任何写（写全在管理路径 gateway）。单点失败不阻断：某个绑定
//! skill/mcp 原本不可读 → warn 跳过，不影响其余绑定装配。

use std::path::{Path, PathBuf};

use sea_orm::DatabaseConnection;

use crate::shared::schema::agent::AgentDef;
use crate::shared::schema::skill::SkillMeta;

pub mod store;

// ── resolve_def（步骤 04）────────────────────────────────────

/// 解析一个 agent 的完整能力面（绑定 skill + mcp 的元数据）
///
/// - agent 定义不存在（软删）→ `Ok(None)`（调用方走"无 agent 绑定"降级路径）；
/// - agent 存在但已禁用 → `Ok(None)`（装配方降级，避免运行时装配禁用 agent）；
/// - 绑定查询结果中丢失的 skill/mcp（原主被删）→ `warn` 并跳过（单点不阻断）；
/// - `db` 必须有值（运行时装配均持久化模式）。
pub async fn resolve_def(
    db: &DatabaseConnection,
    agent_id: i64,
) -> anyhow::Result<Option<AgentDef>> {
    let Some(meta) = store::load_meta(db, agent_id).await? else {
        return Ok(None);
    };
    // 禁用 agent 不参与运行时装配（调用方走现状降级）
    if !meta.enabled {
        tracing::warn!(agent_id, "agent 已被禁用，装配降级为无绑定");
        return Ok(None);
    }
    let skills = store::load_bound_skills(db, agent_id).await?;
    let mcps = store::load_bound_mcps(db, agent_id).await?;
    Ok(Some(AgentDef { meta, skills, mcps }))
}

// ── materialize_skills（步骤 05）──────────────────────────────

/// 将绑定 skill 原本拷贝到 conversation 沙箱 `.agents/skills/{name}/`，
/// 返回沙箱路径 base_dir 的 SkillMeta 集（装配方用它构建 SkillManager）。
///
/// - 目标目录：`{session_workspace}/.agents/skills/{name}/`
/// - 每次 run 全程覆盖拷贝（ADR-031 跟随式更新）：源比目标新 → 覆盖；目标多余 → 清理
/// - 拷贝整个 skill 目录（SKILL.md + 捆绑资源），保证 activate 后相对路径可用
/// - 写一个 `source.json`（owner_user_id / visibility / author / 原本路径）供审计留痕，
///   不落密钥类内容
pub async fn materialize_skills(
    session_workspace: &Path,
    skills: &[SkillMeta],
) -> anyhow::Result<Vec<SkillMeta>> {
    let skills_root = session_workspace.join(".agents").join("skills");
    let mut out = Vec::with_capacity(skills.len());
    for meta in skills {
        let src = PathBuf::from(&meta.base_dir);
        let dst = skills_root.join(&meta.name);
        match fs_ensure_replaced(&src, &dst).await {
            Ok(()) => {}
            Err(e) => {
                // 单点失败不阻断：跳过该项，其余绑定 skill 照常装配
                tracing::warn!(
                    skill = %meta.name,
                    src = %src.display(),
                    error = %e,
                    "绑定 skill 拷贝进沙箱失败，跳过"
                );
                continue;
            }
        }
        write_source_meta(meta, &dst.join("source.json")).await?;
        let mut materialized = meta.clone();
        materialized.base_dir = dst.to_string_lossy().into_owned();
        materialized.location = dst.join("SKILL.md").to_string_lossy().into_owned();
        out.push(materialized);
    }
    Ok(out)
}

/// 全量镜像目录：先把目标清空，再把源目录递归拷贝过去（跟随式更新）。
async fn fs_ensure_replaced(src: &Path, dst: &Path) -> anyhow::Result<()> {
    if !src.exists() {
        return Err(anyhow::anyhow!("skill 原本不存在：{}", src.display()));
    }
    // 目标先清空（多余文件清理，保证镜像一致）
    if dst.exists() {
        tokio::fs::remove_dir_all(dst).await.map_err(|e| {
            anyhow::anyhow!("清理沙箱旧 skill 目录失败（{}）：{e}", dst.display())
        })?;
    }
    tokio::fs::create_dir_all(dst)
        .await
        .map_err(|e| anyhow::anyhow!("创建沙箱目录失败（{}）：{e}", dst.display()))?;
    copy_dir_recursive(src, dst).await
}

/// 递归拷贝目录内容（源 → 目标）
async fn copy_dir_recursive(src: &Path, dst: &Path) -> anyhow::Result<()> {
    let mut entries = tokio::fs::read_dir(src).await.map_err(|e| {
        anyhow::anyhow!("读取 skill 原本失败（{}）：{e}", src.display())
    })?;
    while let Some(entry) = entries.next_entry().await? {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let ft = entry.file_type().await?;
        if ft.is_dir() {
            tokio::fs::create_dir_all(&to).await.map_err(|e| {
                anyhow::anyhow!("创建目录失败（{}）：{e}", to.display())
            })?;
            Box::pin(copy_dir_recursive(&from, &to)).await?;
        } else {
            tokio::fs::copy(&from, &to).await.map_err(|e| {
                anyhow::anyhow!("拷贝文件失败（{} → {}）：{e}", from.display(), to.display())
            })?;
        }
    }
    Ok(())
}

/// 写 source.json（审计留痕：仅出处元数据，不含密钥）
async fn write_source_meta(meta: &SkillMeta, path: &Path) -> anyhow::Result<()> {
    let source = serde_json::json!({
        "owner_user_id": meta.owner_user_id.0,
        "visibility": meta.visibility.to_db_str(),
        "author": meta.author,
        "original_base_dir": meta.base_dir,
    });
    let data = serde_json::to_string_pretty(&source)?;
    tokio::fs::write(path, data)
        .await
        .map_err(|e| anyhow::anyhow!("写 source.json 失败（{}）：{e}", path.display()))
}