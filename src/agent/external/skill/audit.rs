//! 技能审计——安装前静态检查（frontmatter + 捆绑脚本 + 指令外链）。
//!
//! 复用 `script_runtime::ScriptValidator` 的脚本校验管线（路径边界 /
//! 禁止 API / 依赖白名单），保证与 run_script_by_deno 执行时同一套安全标准。

use std::path::Path;

use crate::agent::tool::builtin::script::ScriptValidator;

/// 单条脚本检查结果
#[derive(Debug, Clone)]
pub struct ScriptCheck {
    /// 脚本相对路径
    pub path: String,
    /// 违规项（空 = 通过）
    pub violations: Vec<String>,
}

/// 技能审计报告
#[derive(Debug, Clone, Default)]
pub struct AuditReport {
    /// frontmatter 校验告警（parser warnings）
    pub warnings: Vec<String>,
    /// 捆绑脚本静态检查结果
    pub script_checks: Vec<ScriptCheck>,
    /// 指令中的外部 URL 引用（提示关注，不阻断）
    pub external_urls: Vec<String>,
}

/// 对技能目录做静态审计（frontmatter + 脚本 + 指令外链扫描）
///
/// - frontmatter：经 parser 解析收集 warnings（宽松，不阻断）
/// - 脚本：`{base_dir}/scripts/` 下文件逐一过 `ScriptValidator`（workspace 以技能根为界）
/// - 外链：指令正文中的 `http(s)://` 引用（数据外泄风险提示）
pub fn audit_skill(base_dir: &Path) -> anyhow::Result<AuditReport> {
    let mut report = AuditReport::default();
    let skill_md = base_dir.join("SKILL.md");
    if !skill_md.is_file() {
        anyhow::bail!("技能目录缺少 SKILL.md：{}", base_dir.display());
    }
    let content = std::fs::read_to_string(&skill_md)?;
    if let Some(parsed) = crate::agent::external::skill::parser::parse_skill_md(
        base_dir,
        &content,
        crate::shared::schema::skill::SkillSource::Tenant,
        crate::shared::schema::skill::SkillTrustLevel::Medium,
    )? {
        report.warnings = parsed.warnings;
        // 指令外链扫描
        for url in extract_urls(&parsed.body) {
            report.external_urls.push(url);
        }
    }

    // 捆绑脚本静态检查（scripts/ 目录一层深）
    let scripts_dir = base_dir.join("scripts");
    if let Ok(entries) = std::fs::read_dir(&scripts_dir) {
        let validator = ScriptValidator::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Ok(code) = std::fs::read_to_string(&path) else {
                continue;
            };
            let rel = path
                .strip_prefix(base_dir)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let violations = match validator.validate(&code, base_dir) {
                Ok(()) => Vec::new(),
                Err(v) => v,
            };
            report.script_checks.push(ScriptCheck { path: rel, violations });
        }
    }
    report.script_checks.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(report)
}

/// 提取正文中的外部 URL（http/https）
fn extract_urls(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in body.split_whitespace() {
        if word.starts_with("http://") || word.starts_with("https://") {
            out.push(word.trim_end_matches(['，', '。', ',', ';', ')', '】', '」', '"', '\'']).to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// 判断审计报告是否可安装（危险项 → Err）
///
/// 危险项 = 捆绑脚本存在违规（ScriptValidator violations 非空）。
/// 外链与 frontmatter 告警不阻断（提示人工判断）。
pub fn check_installable(report: &AuditReport) -> anyhow::Result<()> {
    let danger: Vec<&ScriptCheck> = report
        .script_checks
        .iter()
        .filter(|c| !c.violations.is_empty())
        .collect();
    if danger.is_empty() {
        return Ok(());
    }
    let detail: Vec<String> = danger
        .iter()
        .map(|c| {
            format!(
                "  - {}：{}",
                c.path,
                c.violations.join("；")
            )
        })
        .collect();
    anyhow::bail!("技能捆绑脚本存在违规项，拒绝安装：\n{}", detail.join("\n"))
}

/// 低信任来源安装确认（决策部分；交互提示由调用方完成，plan 08 步骤 8）
///
/// - 危险项（捆绑脚本违规）→ Err（硬性拒绝，`--yes` 不能越过）
/// - `yes=true`（--yes 跳过交互）→ Ok(true)，并记录"未经确认安装"审计日志
/// - 其余 → Ok(user_approved)（false = 用户拒绝，调用方取消安装）
pub fn confirm_install(
    meta: &crate::shared::schema::skill::SkillMeta,
    report: &AuditReport,
    yes: bool,
    user_approved: bool,
) -> anyhow::Result<bool> {
    check_installable(report)?;
    if yes {
        tracing::warn!(
            skill = %meta.name,
            source = ?meta.source,
            "低信任技能未经交互确认安装（--yes，审计留痕）"
        );
        return Ok(true);
    }
    Ok(user_approved)
}
