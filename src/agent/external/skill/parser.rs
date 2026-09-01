//! SKILL.md frontmatter 解析器——对齐 agentskills.io Specification。
//!
//! 宽松策略（官方实现指南 Lenient validation）：
//! - 结构性错误（缺 name/description、YAML 不可解析）→ 跳过该技能并记日志
//! - 风格性问题（目录名不匹配、超长）→ 仅 warn，照常加载

use std::collections::HashMap;
use std::path::Path;

use tracing::warn;

use crate::shared::schema::skill::{SkillMeta, SkillSource, SkillTrustLevel};

/// 解析后的技能（frontmatter 元数据 + 正文 + 校验告警）
#[derive(Debug, Clone)]
pub struct ParsedSkill {
    /// 元数据（name/description 校验后填充）
    pub meta: SkillMeta,
    /// 正文（frontmatter 之后的 markdown，剥除分隔符）
    pub body: String,
    /// 校验告警（不阻断加载）
    pub warnings: Vec<String>,
}

/// frontmatter 原始字段（serde_yml 反序列化目标）
///
/// `metadata` 用 `serde_yml::Value` 承载：YAML 值可能是字符串/数字/布尔，
/// 统一宽松接收（取值时按需转字符串）。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct RawFrontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub compatibility: Option<String>,
    #[serde(default)]
    pub metadata: Option<HashMap<String, serde_yml::Value>>,
    #[serde(default, rename = "allowed-tools")]
    pub allowed_tools: Option<String>,
}

/// 从 SKILL.md 文件内容解析技能
///
/// - `dir`：技能根目录（父目录名须与 name 一致，不一致仅 warn）
/// - `source` / `trust`：由供给方（loader）传入，不由文件决定（防伪造信任声明）
///
/// 返回 `Ok(None)` 表示结构性跳过（缺 description / YAML 不可解析），
/// 调用方记日志后忽略该技能。
pub fn parse_skill_md(
    dir: &Path,
    content: &str,
    source: SkillSource,
    trust: SkillTrustLevel,
) -> anyhow::Result<Option<ParsedSkill>> {
    let Some(raw) = parse_frontmatter(content) else {
        return Ok(None);
    };

    let mut warnings: Vec<String> = Vec::new();

    // name：结构性缺失 → 跳过；风格性问题 → warn
    let Some(name) = raw.name.clone() else {
        return Ok(None);
    };
    if let Err(e) = validate_name(&name) {
        if e.contains("不能为空") {
            return Ok(None);
        }
        warnings.push(format!("name 不符合规范（{e}），照常加载"));
    }
    let dir_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !dir_name.is_empty() && dir_name != name {
        warnings.push(format!(
            "目录名 {dir_name} 与 name {name} 不一致（规范要求一致），照常加载"
        ));
    }

    // description：缺失 → 跳过（catalog 披露依赖描述，缺了模型无法触发）
    let Some(description) = raw.description.clone() else {
        return Ok(None);
    };
    if let Err(e) = validate_description(&description) {
        if e.contains("不能为空") {
            return Ok(None);
        }
        warnings.push(format!("description 不符合规范（{e}），照常加载"));
    }

    let body = extract_body(content);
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

    let meta = SkillMeta {
        name,
        description,
        location: dir.join("SKILL.md").to_string_lossy().into_owned(),
        base_dir: dir.to_string_lossy().into_owned(),
        source,
        trust,
        enabled: true,
        version,
        author,
        owner_user_id: 0.into(),
        visibility: crate::shared::schema::agent::Visibility::Tenant,
    };
    Ok(Some(ParsedSkill {
        meta,
        body,
        warnings,
    }))
}

/// 从 SKILL.md 正文解析 frontmatter（YAML 块 → 原始字段）
///
/// - 文件以 `---` 开头，到闭合 `---` 之间为 frontmatter
/// - malformed YAML（如 `description: xxx: yyy` 裸冒号）→ 尝试引号包裹重试
/// - 无 frontmatter / 解析失败 → None
pub fn parse_frontmatter(content: &str) -> Option<RawFrontmatter> {
    let yaml_block = extract_frontmatter_block(content)?;

    // 常规解析
    if let Ok(raw) = serde_yml::from_str::<RawFrontmatter>(yaml_block) {
        return Some(raw);
    }

    // 兜底：裸冒号值加引号后重试（跨客户端兼容，官方指南建议）
    let repaired = quote_bare_colon_values(yaml_block);
    serde_yml::from_str::<RawFrontmatter>(&repaired).ok()
}

/// 提取 frontmatter YAML 块（首个 `---` 与随后 `---` 之间；闭行须为整行 `---`）
fn extract_frontmatter_block(content: &str) -> Option<&str> {
    let rest = content.strip_prefix("---")?;
    let end = rest.find("\n---")?;
    Some(&rest[..end])
}

/// 提取 frontmatter 之后的 markdown 正文（去除前后空白）
fn extract_body(content: &str) -> String {
    let Some(block) = extract_frontmatter_block(content) else {
        return content.trim().to_string();
    };
    let after = &content[block.len() + 4..]; // 跳过 "---\n" + block + "\n---"
    after.trim().to_string()
}

/// 修复裸冒号：`key: value: with: colons` → `key: "value: with: colons"`
///
/// 仅处理未带引号的值行；已引号/数组/对象/多行值不触碰（失败时维持原样，
/// 由调用方整体跳过该技能）。
fn quote_bare_colon_values(block: &str) -> String {
    block
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with('#') || trimmed.starts_with('-') || trimmed.starts_with('[') {
                return line.to_string();
            }
            let Some((key, value)) = trimmed.split_once(':') else {
                return line.to_string();
            };
            let value = value.trim();
            if value.is_empty()
                || value.starts_with('"')
                || value.starts_with('\'')
                || value.starts_with('{')
                || value.starts_with('[')
            {
                return line.to_string();
            }
            if value.contains(':') {
                // 修复裸冒号：值整体加引号
                format!("{key}: \"{}\"", value.replace('"', "'"))
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 名称校验（对齐规范：1-64、小写字母数字+连字符、不首尾连字符、不连续连字符）
///
/// 返回 `Err(描述)` 表示不合规；"不能为空" 属于结构性错误（调用方跳过）。
pub fn validate_name(name: &str) -> Result<(), String> {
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

/// 描述校验（1-1024 字符、非空）
pub fn validate_description(desc: &str) -> Result<(), String> {
    if desc.trim().is_empty() {
        return Err("description 不能为空".into());
    }
    if desc.len() > 1024 {
        return Err(format!("description 超过 1024 字符（{}）", desc.len()));
    }
    Ok(())
}

/// 输出解析告警（统一出口，供 loader 调用；不阻断加载）
pub fn log_warnings(name: &str, warnings: &[String]) {
    for w in warnings {
        warn!(skill = %name, "{w}");
    }
}
