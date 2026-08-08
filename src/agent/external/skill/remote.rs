//! 远程技能安装——Git URL → 本地沙箱目录 + DB 元数据（plan 08 步骤 9）。
//!
//! 受 `skill-remote-enabled` 门禁（安全默认关）；仓库结构兼容两种约定：
//! 单技能仓库（根含 SKILL.md）与技能集合仓库（`skills/{name}/`）。
//! 安装前经 `audit` 静态检查：危险项拒绝，外链/告警提示人工确认；
//! 低信任来源默认交互确认（`--yes` 跳过但审计留痕）。

// selfcheck:ignore-println
// 低信任安装的交互确认属 CLI 管理路径输出（摘要 + y/N 提示），与 cli/skill.rs 一致豁免

use std::io::Write;
use std::path::{Path, PathBuf};

use git2::Repository;
use tracing::info;

use crate::agent::external::skill::audit::{audit_skill, check_installable, confirm_install, AuditReport};
use crate::agent::external::skill::store::upsert_skill;
use crate::shared::schema::skill::{SkillMeta, SkillSource, SkillTrustLevel};

/// 从 Git URL 安装技能
///
/// - 克隆到临时目录 → 定位技能目录 → 静态审计（危险项拒绝）
/// - 低信任确认：交互展示摘要（`--yes` 跳过但审计留痕）
/// - 拷贝到 `{skills_root}/tenant-{tenant_id}/{name}/` → upsert DB 元数据
/// - `skill_name`：技能集合仓库中指定技能（None = 单技能仓库或交互选择）
///
/// 仅允许 https / ssh 协议；`file://` 等本地协议路径拒绝（防路径穿越）。
pub async fn install_from_git(
    db: &sea_orm::DatabaseConnection,
    tenant_id: i64,
    skills_root: &Path,
    url: &str,
    skill_name: Option<&str>,
    yes: bool,
) -> anyhow::Result<SkillMeta> {
    validate_url(url)?;

    let tmp = temp_dir()?;
    let clone = tokio::task::spawn_blocking({
        let tmp = tmp.clone();
        let url = url.to_string();
        move || Repository::clone(&url, &tmp)
    })
    .await
    .map_err(|e| anyhow::anyhow!("克隆任务失败：{e}"))?
    .map_err(|e| anyhow::anyhow!("克隆仓库失败（{url}）：{e}"))?;

    let result = install_from_repo(db, tenant_id, skills_root, &clone, skill_name, yes).await;

    // 清理临时克隆（成功与失败路径都清理）
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// 校验 Git URL 协议（仅 https / ssh，拒绝 file:// 等本地协议）
fn validate_url(url: &str) -> anyhow::Result<()> {
    if url.starts_with("https://") || url.starts_with("git@") {
        Ok(())
    } else {
        anyhow::bail!("仅支持 https:// 或 git@ 协议的 Git URL（拒绝本地协议路径：{url}）")
    }
}

/// 从已克隆仓库定位并安装技能
async fn install_from_repo(
    db: &sea_orm::DatabaseConnection,
    tenant_id: i64,
    skills_root: &Path,
    repo: &Repository,
    skill_name: Option<&str>,
    yes: bool,
) -> anyhow::Result<SkillMeta> {
    let workdir = repo
        .workdir()
        .ok_or_else(|| anyhow::anyhow!("仓库无工作目录（bare 仓库不支持）"))?;
    let candidates = locate_skill_dirs(workdir, skill_name)?;
    if candidates.is_empty() {
        anyhow::bail!("仓库中未找到技能目录（期望根含 SKILL.md 或 skills/<name>/SKILL.md）");
    }
    if candidates.len() > 1 {
        anyhow::bail!(
            "仓库包含多个技能（{}），请用 --skill-name 指定：{}",
            candidates.len(),
            candidates
                .iter()
                .map(|p| p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let src = &candidates[0];

    // 静态审计：危险项拒绝安装（check_installable）
    let report = audit_skill(src)?;
    check_installable(&report)?;

    // 解析元数据（src 位置）——确认摘要与最终落库共用
    let content = std::fs::read_to_string(src.join("SKILL.md"))?;
    let preview = match crate::agent::external::skill::parser::parse_skill_md(
        src,
        &content,
        SkillSource::Remote,
        SkillTrustLevel::Low,
    )? {
        Some(parsed) => parsed.meta,
        None => anyhow::bail!("技能解析失败：{}", src.display()),
    };

    // 低信任确认：交互展示摘要（--yes 跳过但审计留痕；危险项已在上面硬拒绝）
    let user_approved = if yes {
        false
    } else {
        print_confirm_summary(&preview, &report);
        ask_yes_no(&preview.name)
    };
    if !confirm_install(&preview, &report, yes, user_approved)? {
        anyhow::bail!("已取消安装（低信任来源需用户确认）");
    }

    // 拷贝到沙箱目录（覆盖式：目录存在则先清空——同技能重装语义）
    let dest = skills_root.join(format!("tenant-{tenant_id}")).join(&preview.name);
    copy_dir(src, &dest)?;

    let meta = SkillMeta {
        name: preview.name.clone(),
        description: preview.description.clone(),
        location: dest.join("SKILL.md").to_string_lossy().into_owned(),
        base_dir: dest.to_string_lossy().into_owned(),
        source: SkillSource::Remote,
        trust: SkillTrustLevel::Low,
        enabled: true,
        version: preview.version.clone(),
        author: preview.author.clone(),
    };

    upsert_skill(db, tenant_id, &meta).await?;
    info!(skill = %meta.name, tenant = tenant_id, "远程技能安装完成（source=remote, trust=low）");
    Ok(meta)
}

/// 打印安装确认摘要（低信任来源安装前展示，plan 08 步骤 8 信任确认流程）
fn print_confirm_summary(meta: &SkillMeta, report: &AuditReport) {
    println!("技能：{}（source=remote, trust=low）", meta.name);
    println!("描述：{}", meta.description);
    if !report.script_checks.is_empty() {
        let list: Vec<String> = report.script_checks.iter().map(|c| c.path.clone()).collect();
        println!("捆绑脚本：{}", list.join(", "));
    }
    if !report.external_urls.is_empty() {
        println!(
            "注意：指令含 {} 条外部链接，安装后可 `mas skill audit {}` 复核",
            report.external_urls.len(),
            meta.name
        );
    }
}

/// 交互确认（返回 false = 用户拒绝）
fn ask_yes_no(name: &str) -> bool {
    print!("确认安装低信任技能 {name}？[y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
}

/// 定位仓库中的技能目录（供 install_from_repo 与单测共用）
///
/// - 根含 SKILL.md → 单技能仓库
/// - `skills/{name}/SKILL.md` → 技能集合仓库
pub fn locate_skill_dirs(workdir: &Path, skill_name: Option<&str>) -> anyhow::Result<Vec<PathBuf>> {
    let mut out: Vec<PathBuf> = Vec::new();
    if workdir.join("SKILL.md").is_file() {
        out.push(workdir.to_path_buf());
        return Ok(out);
    }
    let skills_dir = workdir.join("skills");
    if skills_dir.is_dir() {
        let Ok(entries) = std::fs::read_dir(&skills_dir) else {
            return Ok(out);
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_dir() && dir.join("SKILL.md").is_file() {
                let name = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if let Some(want) = skill_name {
                    if want == name {
                        return Ok(vec![dir]);
                    }
                } else {
                    out.push(dir);
                }
            }
        }
    }
    Ok(out)
}

/// 递归拷贝目录（覆盖语义：目标存在先清空；CLI 本地安装与远程安装共用）
pub fn copy_dir(src: &Path, dest: &Path) -> anyhow::Result<()> {
    if dest.exists() {
        std::fs::remove_dir_all(dest)?;
    }
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let target = dest.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target)?;
        } else {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// 独立临时目录（安装完成后删除）
fn temp_dir() -> anyhow::Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!(
        "mas-skill-remote-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)
        .map_err(|e| anyhow::anyhow!("创建临时目录失败（{}）：{e}", dir.display()))?;
    Ok(dir)
}
