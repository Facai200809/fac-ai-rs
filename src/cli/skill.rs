//! Skill 管理命令（plan 08 步骤 8/9）：list / install / remove / audit。
//!
//! 用法：
//! - `mas skill list` → 列出技能（来源/信任/启用/版本）
//! - `mas skill install <本地目录|Git URL> --tenant-id N [--yes]` → 安装
//! - `mas skill remove <name> --tenant-id N` → 软删除
//! - `mas skill audit <name> --tenant-id N` → 静态审计报告
//!
//! 管理命令需要 DB（agent_skills 元数据），连接失败直接报错退出。

// selfcheck:ignore-coverage
// 交互式 CLI + 活体数据库读写，无可测纯逻辑（逻辑在 skill 模块，此处仅解析与分发）

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::agent::external::skill::audit::{audit_skill, check_installable};
use crate::agent::external::skill::builtin;
use crate::agent::external::skill::loader;
use crate::agent::external::skill::store::{delete_skill, list_skills, upsert_skill};
use crate::agent::external::skill::remote;
use crate::shared::config::loader::AppConfig;
use crate::shared::schema::skill::SkillSource;

/// 顶层 `mas skill` 参数
#[derive(Parser, Debug)]
pub struct SkillArgs {
    #[command(subcommand)]
    pub command: SkillSubCommand,
}

/// Skill 子命令枚举
#[derive(Subcommand, Debug)]
pub enum SkillSubCommand {
    /// 列出可用技能（来源/信任级/启用状态）
    List,
    /// 安装技能（本地目录或 Git URL；Git 受 skill-remote-enabled 门禁）
    Install {
        /// 技能来源路径（本地目录或 Git URL）
        source: String,
        /// 目标租户（默认 0 = 平台级）
        #[arg(long, default_value = "0")]
        tenant_id: i64,
        /// 低信任来源跳过交互确认（审计仍留痕）
        #[arg(long)]
        yes: bool,
        /// 技能集合仓库中指定技能名（Git 安装用）
        #[arg(long)]
        skill_name: Option<String>,
    },
    /// 移除技能（软删除元数据，沙箱目录保留供审计追溯）
    Remove {
        /// 技能名
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 审计技能：frontmatter 校验 + 脚本静态检查 + 外链提示
    Audit {
        /// 技能名（优先查 DB 元数据定位目录）
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
}

/// Skill 子命令入口
pub fn run(cfg: &AppConfig, args: SkillArgs) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async { run_inner(cfg, args).await })
}

async fn run_inner(cfg: &AppConfig, args: SkillArgs) -> anyhow::Result<()> {
    match args.command {
        SkillSubCommand::List => {
            let db = connect(cfg).await?;
            // 内置种子登记到平台级（幂等）：DB 是元数据唯一真相源（plan 08 步骤 7 设计要点 1）
            seed_builtin(&db, &skills_root(cfg)).await?;
            let metas = list_skills(&db, 0, false).await?;
            print_skills(&metas);
            Ok(())
        }
        SkillSubCommand::Install {
            source,
            tenant_id,
            yes,
            skill_name,
        } => {
            let db = connect(cfg).await?;
            if is_git_url(&source) {
                if !cfg.agent.skill_remote_enabled {
                    anyhow::bail!(
                        "远程安装未开启：请设置 [agent] skill-remote-enabled = true 后重试"
                    );
                }
                let meta = remote::install_from_git(
                    &db,
                    tenant_id,
                    &skills_root(cfg),
                    &source,
                    skill_name.as_deref(),
                    yes,
                )
                .await?;
                println!("安装完成：{}（tenant={tenant_id}，source=remote，trust=low）", meta.name);
                if !yes {
                    println!("提示：远程技能信任级为 low，建议先 `mas skill audit {}` 复核。", meta.name);
                }
            } else {
                install_local(cfg, &db, &source, tenant_id, yes).await?;
            }
            Ok(())
        }
        SkillSubCommand::Remove { name, tenant_id } => {
            let db = connect(cfg).await?;
            delete_skill(&db, tenant_id, &name).await?;
            println!("已移除技能：{name}（tenant={tenant_id}）");
            Ok(())
        }
        SkillSubCommand::Audit { name, tenant_id } => {
            let db = connect(cfg).await?;
            let metas = list_skills(&db, tenant_id, false).await?;
            let meta = metas
                .iter()
                .find(|m| m.name == name)
                .ok_or_else(|| anyhow::anyhow!("技能不存在：{name}（tenant={tenant_id}）"))?;
            let report = audit_skill(std::path::Path::new(&meta.base_dir))?;
            print_report(&meta.name, &report)?;
            check_installable(&report)?;
            Ok(())
        }
    }
}

/// 本地目录安装（trust=Medium 租户级，无需交互确认；危险项仍拒绝）
async fn install_local(
    cfg: &AppConfig,
    db: &sea_orm::DatabaseConnection,
    source: &str,
    tenant_id: i64,
    _yes: bool,
) -> anyhow::Result<()> {
    let src = PathBuf::from(source);
    if !src.is_dir() {
        anyhow::bail!("安装源不是有效目录：{source}");
    }
    // 单技能目录（根含 SKILL.md）或技能集合目录（子目录含 SKILL.md）
    let skill_dirs = locate_local_skills(&src);
    if skill_dirs.is_empty() {
        anyhow::bail!("目录中未找到技能（期望含 SKILL.md）：{source}");
    }
    let dest_root = skills_root(cfg).join(format!("tenant-{tenant_id}"));
    for skill_dir in skill_dirs {
        let report = audit_skill(&skill_dir)?;
        check_installable(&report)?;
        let name = skill_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // 拷贝到沙箱目录（复用 remote::copy_dir，避免重复实现）
        let dest = dest_root.join(&name);
        remote::copy_dir(&skill_dir, &dest)?;
        // 重新解析元数据（base_dir 指向沙箱位置）
        let content = std::fs::read_to_string(dest.join("SKILL.md"))?;
        let Some(parsed) = crate::agent::external::skill::parser::parse_skill_md(
            &dest,
            &content,
            SkillSource::Tenant,
            crate::shared::schema::skill::SkillTrustLevel::Medium,
        )?
        else {
            anyhow::bail!("技能解析失败：{name}");
        };
        let meta = parsed.meta;
        upsert_skill(db, tenant_id, &meta).await?;
        println!("安装完成：{}（tenant={tenant_id}，source=tenant）", meta.name);
    }
    Ok(())
}

/// 定位本地目录中的技能目录（根含 SKILL.md 或一层子目录含 SKILL.md）
fn locate_local_skills(src: &PathBuf) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if src.join("SKILL.md").is_file() {
        out.push(src.clone());
        return out;
    }
    if let Ok(entries) = std::fs::read_dir(src) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_dir() && dir.join("SKILL.md").is_file() {
                out.push(dir);
            }
        }
    }
    out.sort();
    out
}

/// 判断是否 Git URL
fn is_git_url(source: &str) -> bool {
    source.starts_with("https://") || source.starts_with("git@")
}

/// 连接 DB
async fn connect(cfg: &AppConfig) -> anyhow::Result<sea_orm::DatabaseConnection> {
    crate::shared::db::connector::connect(&cfg.database).await
}

/// 技能根目录（与 agent 装配一致）
fn skills_root(cfg: &AppConfig) -> PathBuf {
    PathBuf::from(&cfg.agent.workspace).join("skills")
}

/// 内置种子登记到平台级（tenant=0）：落盘 → 扫描 → upsert（幂等）
async fn seed_builtin(db: &sea_orm::DatabaseConnection, root: &PathBuf) -> anyhow::Result<()> {
    let builtin_root = root.join("builtin");
    builtin::ensure_builtin_skills(&builtin_root).await?;
    for p in loader::scan_skills(&builtin_root).await {
        upsert_skill(db, 0, &p.meta).await?;
    }
    Ok(())
}

/// 打印技能清单
fn print_skills(metas: &[crate::shared::schema::skill::SkillMeta]) {
    println!("{:<24} {:<10} {:<8} {:<8} {:<10} {}", "名称", "来源", "信任", "启用", "版本", "描述");
    println!("{}", "-".repeat(110));
    for m in metas {
        println!(
            "{:<24} {:<10} {:<8} {:<8} {:<10} {}",
            m.name,
            format!("{:?}", m.source).to_lowercase(),
            format!("{:?}", m.trust).to_lowercase(),
            if m.enabled { "是" } else { "否" },
            m.version,
            truncate(&m.description, 40),
        );
    }
}

/// 打印审计报告
fn print_report(name: &str, report: &crate::agent::external::skill::audit::AuditReport) -> anyhow::Result<()> {
    println!("═══ 技能审计：{name} ═══");
    println!("\n[frontmatter]");
    if report.warnings.is_empty() {
        println!("  无告警");
    } else {
        for w in &report.warnings {
            println!("  WARN: {w}");
        }
    }
    println!("\n[捆绑脚本]");
    if report.script_checks.is_empty() {
        println!("  无脚本");
    } else {
        for c in &report.script_checks {
            if c.violations.is_empty() {
                println!("  OK: {}", c.path);
            } else {
                println!("  FAIL: {} → {}", c.path, c.violations.join("；"));
            }
        }
    }
    println!("\n[外部链接]");
    if report.external_urls.is_empty() {
        println!("  无");
    } else {
        for u in &report.external_urls {
            println!("  NOTE: {u}");
        }
    }
    Ok(())
}

/// 截断长文本（展示用）
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let t: String = s.chars().take(max).collect();
        format!("{t}…")
    }
}
