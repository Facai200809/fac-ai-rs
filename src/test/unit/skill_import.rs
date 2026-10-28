//! worker/skill_import 纯逻辑单元测试（ADR-036 zip 异步导入）。
//!
//! 覆盖：路径清洗（sanitize_relative_path）、扩展名白名单、元数据垃圾静默跳过
//! （should_skip）、skill 真实根推导（skill_root_from 剥外层包装目录）、
//! skill name 校验、frontmatter 解析。

use std::path::{Path, PathBuf};

use crate::worker::skill_import::{
    is_allowed_extension, parse_frontmatter, sanitize_relative_path, should_skip,
    skill_root_from, validate_skill_name,
};

#[test]
fn sanitize_rejects_traversal_and_absolute() {
    assert!(sanitize_relative_path("../evil.md").is_err());
    assert!(sanitize_relative_path("a/../../evil.md").is_err());
    assert!(sanitize_relative_path("/etc/passwd").is_err());
    assert!(sanitize_relative_path("").is_err());
}

#[test]
fn sanitize_keeps_normal_and_curdir() {
    assert_eq!(
        sanitize_relative_path("src/SKILL.md").unwrap(),
        PathBuf::from("src/SKILL.md")
    );
    // 忽略当前目录段
    assert_eq!(
        sanitize_relative_path("./docs/readme.md").unwrap(),
        PathBuf::from("docs/readme.md")
    );
}

#[test]
fn extension_whitelist() {
    assert!(is_allowed_extension("SKILL.md"));
    assert!(is_allowed_extension("scripts/tool.ts"));
    assert!(is_allowed_extension("data.xlsx"));
    assert!(is_allowed_extension("main.py"));
    assert!(is_allowed_extension("scripts/deploy.sh"));
    assert!(is_allowed_extension("scripts/pdf2png.swift"));
    assert!(is_allowed_extension("component.tsx"));
    // 2026-09-18 扩项（ADR-043）：前端类脚本 / 样式 / JSX 源文件放行
    assert!(is_allowed_extension("scripts/render.js"));
    assert!(is_allowed_extension("assets/theme.css"));
    assert!(is_allowed_extension("assets/theme.less"));
    assert!(is_allowed_extension("assets/theme.scss"));
    assert!(is_allowed_extension("components/Card.jsx"));
    // 2026-10-28 扩项：csv 数据文件放行
    assert!(is_allowed_extension("data/scores.csv"));
    // 大写扩展名归一放行
    assert!(is_allowed_extension("assets/THEME.CSS"));
    assert!(!is_allowed_extension("run.sh.example"));
    assert!(!is_allowed_extension("photo.png"));
    assert!(!is_allowed_extension("noext"));
}

#[test]
fn skip_metadata_junk() {
    // __MACOSX/ 目录整棵静默跳过
    assert!(should_skip("__MACOSX/_SKILL.md"));
    assert!(should_skip("__MACOSX/scripts/./tool.js"));
    // AppleDouble 资源分支：._ 开头
    assert!(should_skip("__MACOSX/._pptx"));
    assert!(should_skip("scripts/._tool.ts"));
    // macOS Finder 元数据：.DS_Store 完全匹配
    assert!(should_skip(".DS_Store"));
    assert!(should_skip("exam-student-analysis/.DS_Store"));
    assert!(should_skip("scripts/.DS_Store"));
    // 合法文件不跳过
    assert!(!should_skip("SKILL.md"));
    assert!(!should_skip("scripts/tool.ts"));
    assert!(!should_skip("main.py"));
}

#[test]
fn skill_root_剥掉zip外层包装目录() {
    let ws = Path::new("/staging/1.x");
    // 常见：顶层带与技能同名包装目录 pptx/SKILL.md → 发布 pptx/
    assert_eq!(
        skill_root_from(ws, "pptx/SKILL.md"),
        PathBuf::from("/staging/1.x/pptx")
    );
    // 多层嵌套（如 a/b/SKILL.md）→ 发布 a/b/
    assert_eq!(
        skill_root_from(ws, "a/b/SKILL.md"),
        PathBuf::from("/staging/1.x/a/b")
    );
    // SKILL.md 位于 zip 根 → 发布整个工作区（与旧行为一致）
    assert_eq!(skill_root_from(ws, "SKILL.md"), PathBuf::from("/staging/1.x"));
}

#[test]
fn skill_name_validation() {
    assert!(validate_skill_name("my-skill").is_ok());
    assert!(validate_skill_name("myskill2").is_ok());
    assert!(validate_skill_name("My-Skill").is_err()); // 大写
    assert!(validate_skill_name("-skill").is_err()); // 首连字符
    assert!(validate_skill_name("skill-").is_err()); // 尾连字符
    assert!(validate_skill_name("a--b").is_err()); // 连续连字符
    assert!(validate_skill_name("").is_err());
    assert!(validate_skill_name(&"a".repeat(65)).is_err());
}

#[test]
fn frontmatter_parse_ok() {
    let content = "---\nname: demo-skill\ndescription: 演示技能\nmetadata:\n  version: \"1.2.0\"\n  author: alice\n---\n# Body\n";
    let p = parse_frontmatter(content).unwrap();
    assert_eq!(p.name, "demo-skill");
    assert_eq!(p.description, "演示技能");
    assert_eq!(p.version, "1.2.0");
    assert_eq!(p.author, "alice");
}

#[test]
fn frontmatter_parse_defaults() {
    let content = "---\nname: demo-skill\n---\nbody";
    let p = parse_frontmatter(content).unwrap();
    assert_eq!(p.description, "");
    assert_eq!(p.version, "0.0.0");
    assert_eq!(p.author, "unknown");
}

#[test]
fn frontmatter_parse_missing_name_rejected() {
    assert!(parse_frontmatter("---\ndescription: x\n---\nbody").is_err());
    assert!(parse_frontmatter("not frontmatter").is_err()); // 未以 --- 开头
    assert!(parse_frontmatter("---\nname: a\n").is_err()); // 未闭合
}
