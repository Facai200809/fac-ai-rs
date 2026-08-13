//! 技能目录扫描——发现技能根目录下的所有技能。
//!
//! 规则（对齐 agentskills.io 客户端实现指南）：
//! - `root` 下每个含 `SKILL.md` 的子目录 = 一个技能（深度 1，不递归）
//! - 跳过 `.git` / `node_modules`；子目录数量上限 2000（防失控扫描）
//! - 结构性失败（缺 description / 坏 frontmatter）记日志跳过；warn 类照常收录
//! - 同名去重：保留后扫描到的并 warn（后扫描 = 更靠近部署层）

use std::path::Path;

use tracing::{error, warn};

use super::parser::{self, ParsedSkill};
use crate::shared::schema::skill::{SkillSource, SkillTrustLevel};

/// 扫描子目录数量上限（防失控扫描）
const MAX_SCAN_DIRS: usize = 2000;

/// 扫描技能根目录下的所有技能（深度 1，平铺不分子目录）
///
/// 返回按 name 排序的技能列表。source / trust 为默认值（Builtin / High），
/// 实际来源由 DB 记录决定（load_all_skills 合并时覆盖）。
pub async fn scan_all_skills(root: &Path) -> Vec<ParsedSkill> {
    scan_with_source(root, SkillSource::Builtin, SkillTrustLevel::High).await
}

/// 通用扫描实现（来源与信任由调用方注入，技能文件无权声明）
async fn scan_with_source(root: &Path, source: SkillSource, trust: SkillTrustLevel) -> Vec<ParsedSkill> {
    let mut out: Vec<ParsedSkill> = Vec::new();

    // 目录不存在 / 不可读 → 空结果（不报错：技能是增强能力）
    let Ok(mut entries) = std::fs::read_dir(root).map(|e| {
        let mut v: Vec<_> = e.flatten().collect();
        // 按目录名排序：扫描顺序确定，去重语义稳定（保留排序靠后的）
        v.sort_by_key(|e| e.file_name());
        v
    }) else {
        return out;
    };
    let mut scanned = 0usize;
    for entry in entries.drain(..) {
        scanned += 1;
        if scanned > MAX_SCAN_DIRS {
            warn!(root = %root.display(), "技能目录扫描超过 {} 个上限，停止扫描", MAX_SCAN_DIRS);
            break;
        }
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // 跳过元目录
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        let skill_md = dir.join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&skill_md) else {
            error!(dir = %dir.display(), "读取 SKILL.md 失败，跳过该技能");
            continue;
        };
        match parser::parse_skill_md(&dir, &content, source, trust) {
            Ok(Some(skill)) => {
                parser::log_warnings(&skill.meta.name, &skill.warnings);
                out.push(skill);
            }
            Ok(None) => {
                error!(dir = %dir.display(), "SKILL.md 结构性解析失败（缺 name/description 或 YAML 不可解析），跳过");
            }
            Err(e) => {
                error!(dir = %dir.display(), "解析 SKILL.md 出错：{e}");
            }
        }
    }

    // 同名去重：保留扫描顺序中最后出现的（记录 warn）
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    out.reverse();
    out.retain(|s| {
        if seen.insert(s.meta.name.clone()) {
            true
        } else {
            warn!(skill = %s.meta.name, "技能名重复，保留后扫描到的（shadow）");
            false
        }
    });
    out.reverse();

    out.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
    out
}

/// 递归拷贝目录（覆盖语义：目标存在先清空）
///
/// CLI 本地安装（install_local）依赖此函数。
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
