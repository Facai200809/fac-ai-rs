//! gateway skill handler 纯逻辑单元测试（ADR-040 skill 表单直填创建 / 预览 / 更新）。
//!
//! 归口 src/test/unit/，测试 `gateway::handler::business::skill` 暴露的 crate 级辅助函数：
//! - `validate_skill_name`（name 合法性）
//! - `resolve_trust_level` / `resolve_visibility`（默认值与枚举校验）
//! - `tools_to_json`（allowed_tools 归一为 JSON 数组）
//! - `parse_preview_frontmatter` / `extract_zip_preview`（zip 预览解析）

use std::io::Write;
use std::path::PathBuf;

use crate::gateway::handler::business::skill::{
    extract_zip_to_skill, parse_preview_frontmatter, resolve_trust_level, resolve_visibility,
    tools_to_json, validate_skill_name,
};

/// 在内存构造 zip（files 为 (相对路径, 内容)），写入临时目录返回 zip 绝对路径。
/// base 用于区分测试用例，避免并行测试间文件重名。
fn write_zip(base: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        for (name, data) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }
    let path = std::env::temp_dir().join(format!("skill-handler-{base}.zip"));
    std::fs::write(&path, buf.into_inner()).unwrap();
    path
}

#[test]
fn name_validation() {
    assert!(validate_skill_name("my-skill").is_ok());
    assert!(validate_skill_name("myskill2").is_ok());
    assert!(validate_skill_name("My-Skill").is_err());
    assert!(validate_skill_name("-skill").is_err());
    assert!(validate_skill_name("skill-").is_err());
    assert!(validate_skill_name("a--b").is_err());
    assert!(validate_skill_name("").is_err());
}

#[test]
fn trust_and_visibility_resolution() {
    assert_eq!(resolve_trust_level(None).unwrap(), "medium");
    assert_eq!(resolve_trust_level(Some("high")).unwrap(), "high");
    assert!(resolve_trust_level(Some("x")).is_err());
    assert_eq!(resolve_visibility(None).unwrap(), "tenant");
    assert_eq!(resolve_visibility(Some("global")).unwrap(), "global");
    assert!(resolve_visibility(Some("x")).is_err());
}

#[test]
fn tools_json_empty_and_normalized() {
    assert_eq!(tools_to_json(&None), None);
    assert_eq!(tools_to_json(&Some(vec![])), None);
    let binding = tools_to_json(&Some(vec!["read_file".into(), "run_script_by_deno".into()])).unwrap();
    let v = binding.as_array().unwrap();
    assert_eq!(v.len(), 2);
}

#[test]
fn preview_frontmatter_parse() {
    let content = "---\nname: demo-skill\ndescription: 演示技能\nmetadata:\n  version: \"1.2.0\"\n  author: alice\nallowed-tools: read_file run_script_by_deno\n---\nBody";
    let p = parse_preview_frontmatter(content).unwrap();
    assert_eq!(p.name, "demo-skill");
    assert_eq!(p.description, "演示技能");
    assert_eq!(p.version, "1.2.0");
    assert_eq!(p.author, "alice");
    assert_eq!(
        p.allowed_tools,
        Some(vec!["read_file".into(), "run_script_by_deno".into()])
    );
}

#[test]
fn preview_zip_extract_success() {
    let zip_path = write_zip(
        "success",
        &[
            (
                "SKILL.md",
                b"---\nname: demo-skill\ndescription: d\nallowed-tools: read_file\n---\nBody",
            ),
            ("scripts/tool.ts", b"// tool"),
        ],
    );
    let tenant_scope = std::env::temp_dir().join("skill-handler-success-scope");
    let base_dir = tenant_scope.join("demo-skill");
    let r = extract_zip_to_skill(&zip_path, &tenant_scope, false);
    let _ = std::fs::remove_file(&zip_path);
    let resp = r.unwrap();
    assert_eq!(resp.name, "demo-skill");
    assert_eq!(resp.file_count, 2);
    assert_eq!(resp.allowed_tools, Some(vec!["read_file".into()]));
    assert_eq!(resp.base_dir, base_dir.to_string_lossy());
    // 文件确实落盘到 base_dir
    assert!(base_dir.join("SKILL.md").exists());
    assert!(base_dir.join("scripts/tool.ts").exists());
    let _ = std::fs::remove_dir_all(&tenant_scope);
}

#[test]
fn preview_zip_wrapper_dir_stripped_not_double_nested() {
    // zip 顶层带与技能同名的包装目录（demo-skill/SKILL.md）→ 应剥离包装目录，避免双层嵌套
    let zip_path = write_zip(
        "wrapped",
        &[
            (
                "demo-skill/SKILL.md",
                b"---\nname: demo-skill\ndescription: d\n---\nBody",
            ),
            ("demo-skill/scripts/tool.ts", b"// tool"),
            ("README.md", b"# root readme (out of wrapper)"),
        ],
    );
    let tenant_scope = std::env::temp_dir().join("skill-handler-wrapped-scope");
    let _ = std::fs::remove_dir_all(&tenant_scope); // 清理上次可能残留
    let base_dir = tenant_scope.join("demo-skill");
    let r = extract_zip_to_skill(&zip_path, &tenant_scope, false);
    let _ = std::fs::remove_file(&zip_path);
    let resp = r.unwrap();
    assert_eq!(resp.file_count, 2);
    // SKILL.md 与脚本都应在 base_dir 根处，而不是 base_dir/demo-skill/SKILL.md
    assert!(base_dir.join("SKILL.md").exists());
    assert!(base_dir.join("scripts/tool.ts").exists());
    assert!(!base_dir.join("demo-skill/SKILL.md").exists());
    assert!(!base_dir.join("README.md").exists()); // 包装目录外的条目应被丢弃
    let _ = std::fs::remove_dir_all(&tenant_scope);
}

#[test]
fn preview_zip_directory_conflict_without_overwrite_rejected() {
    let zip_path = write_zip(
        "conflict",
        &[(
            "SKILL.md",
            b"---\nname: conflict-skill\ndescription: d\n---\nBody",
        )],
    );
    let tenant_scope = std::env::temp_dir().join("skill-handler-conflict-scope");
    let base_dir = tenant_scope.join("conflict-skill");
    std::fs::create_dir_all(&base_dir).unwrap();
    // 目标目录已存在且未携带 update_skill_id → 报错
    let r = extract_zip_to_skill(&zip_path, &tenant_scope, false);
    let _ = std::fs::remove_file(&zip_path);
    let _ = std::fs::remove_dir_all(&tenant_scope);
    assert!(r.is_err());
    assert!(r.err().unwrap().to_string().contains("技能目录已存在"));
}

#[test]
fn preview_zip_overwrite_clears_stale_files() {
    let zip_path = write_zip(
        "overwrite",
        &[(
            "SKILL.md",
            b"---\nname: overwrite-skill\ndescription: d\n---\nBody",
        )],
    );
    let tenant_scope = std::env::temp_dir().join("skill-handler-overwrite-scope");
    let base_dir = tenant_scope.join("overwrite-skill");
    std::fs::create_dir_all(&base_dir).unwrap();
    std::fs::write(base_dir.join("stale.ts"), b"old").unwrap();
    // 携带 update_skill_id（overwrite=true）→ 先删后写，清掉旧文件
    let r = extract_zip_to_skill(&zip_path, &tenant_scope, true);
    let _ = std::fs::remove_file(&zip_path);
    let _ = r.unwrap(); // 覆盖成功
    assert!(base_dir.join("SKILL.md").exists());
    assert!(!base_dir.join("stale.ts").exists(), "覆盖应先删旧文件");
    let _ = std::fs::remove_dir_all(&tenant_scope);
}

#[test]
fn preview_zip_missing_skill_md_rejected() {
    let zip_path = write_zip("missing", &[("readme.md", b"# no skill")]);
    let tenant_scope = std::env::temp_dir().join("skill-handler-missing-scope");
    let r = extract_zip_to_skill(&zip_path, &tenant_scope, false);
    assert!(r.err().unwrap().to_string().contains("缺少 SKILL.md"));
}