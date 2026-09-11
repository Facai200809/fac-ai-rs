//! 产物路径工具测试——shared/schema/artifact.rs + shared/policy/artifact.rs。
//!
//! 聚焦纯逻辑：
//! - `resolve_workspace_path`：相对拼接 / `..` 越界 / workspace 内绝对路径放行
//! - `workspace_relative_path`：相对原样 / 绝对 strip 前缀 / 越界 None（ADR-028 Q3 相对路径形态）
//! - `is_allowed_artifact_extension`：产物类型白名单校验（ADR-043 迁入 shared/policy/artifact）
//! - `is_allowed_display_artifact_extension`：展示侧白名单校验（ADR-044，排除 ts/tsx/js/py/pyc 脚本类）

use std::path::PathBuf;

use crate::shared::policy::artifact::{
    is_allowed_artifact_extension, is_allowed_display_artifact_extension,
};
use crate::shared::schema::artifact::{
    file_suffix, format_file_size, is_safe_relative_path, resolve_workspace_path,
    workspace_relative_path,
};

fn ws() -> PathBuf {
    PathBuf::from("/ws/conv-42")
}

// ── resolve_workspace_path ──

#[test]
fn 相对路径拼接workspace前缀() {
    let full = resolve_workspace_path(&ws(), "data.json").expect("应解析成功");
    assert_eq!(full, PathBuf::from("/ws/conv-42/data.json"));
}

#[test]
fn 相对子目录路径拼接workspace前缀() {
    let full = resolve_workspace_path(&ws(), "sub/report.html").expect("应解析成功");
    assert_eq!(full, PathBuf::from("/ws/conv-42/sub/report.html"));
}

#[test]
fn 相对路径越界被拒() {
    assert!(resolve_workspace_path(&ws(), "../data.json").is_none(), "根层级 .. 应越界");
    assert!(resolve_workspace_path(&ws(), "a/../../b.json").is_none(), "跨根 .. 应越界");
    assert!(resolve_workspace_path(&ws(), "/etc/passwd").is_none(), "workspace 外绝对路径应拒绝");
}

#[test]
fn 绝对路径仅限workspace内() {
    let inside = resolve_workspace_path(&ws(), "/ws/conv-42/sub/file.txt").expect("workspace 内绝对路径应放行");
    assert_eq!(inside, PathBuf::from("/ws/conv-42/sub/file.txt"));
    assert!(
        resolve_workspace_path(&ws(), "/ws/conv-99/file.txt").is_none(),
        "其他 conversation 的 workspace 应越界"
    );
}

#[test]
fn 安全相对路径词法检查() {
    assert!(is_safe_relative_path("data.json"));
    assert!(is_safe_relative_path("sub/deep/file.tsx"));
    assert!(is_safe_relative_path("./a/./b.md"));
    assert!(!is_safe_relative_path("../a.md"));
    assert!(!is_safe_relative_path("a/../../b.md"));
    assert!(!is_safe_relative_path("/abs/path.md"));
}

// ── workspace_relative_path（ADR-028 Q3 相对路径形态归一）──

#[test]
fn 相对路径推导原样返回() {
    assert_eq!(
        workspace_relative_path(&ws(), "data.json").as_deref(),
        Some("data.json")
    );
    assert_eq!(
        workspace_relative_path(&ws(), "sub/report.html").as_deref(),
        Some("sub/report.html")
    );
}

#[test]
fn workspace内绝对路径推导为相对路径() {
    assert_eq!(
        workspace_relative_path(&ws(), "/ws/conv-42/data.json").as_deref(),
        Some("data.json")
    );
    assert_eq!(
        workspace_relative_path(&ws(), "/ws/conv-42/sub/file.tsx").as_deref(),
        Some("sub/file.tsx")
    );
}

#[test]
fn 越界路径推导为None() {
    assert!(workspace_relative_path(&ws(), "../data.json").is_none());
    assert!(workspace_relative_path(&ws(), "/etc/passwd").is_none());
    assert!(workspace_relative_path(&ws(), "/ws/conv-99/a.md").is_none());
    // workspace 根本身：无产物文件语义
    assert!(workspace_relative_path(&ws(), "/ws/conv-42").is_none());
}

// ── is_allowed_artifact_extension 写入侧白名单 ──

#[test]
fn 产物类型白名单校验() {
    // 写入侧：呈现类与脚本类均放行
    for ext in [
        "md", "json", "html", "ts", "tsx", "js", "svg", "pptx", "py", "pyc", "ppt", "xlsx",
        "xls", "pdf", "docx", "doc",
    ] {
        assert!(
            is_allowed_artifact_extension(&format!("file.{ext}")),
            "{ext} 应在写入白名单内"
        );
    }
    // 大写扩展名归一放行
    assert!(is_allowed_artifact_extension("DATA.JSON"));
    // 非白名单类型拒绝
    for bad in ["file.env", "file.db", "file", "file.txt", "noext"] {
        assert!(
            !is_allowed_artifact_extension(bad),
            "{bad} 不应在写入白名单内"
        );
    }
}

// ── is_allowed_display_artifact_extension 展示侧白名单 ──

#[test]
fn 展示类型白名单校验() {
    // 展示侧：呈现类放行
    for ext in ["md", "json", "html", "svg", "pptx", "ppt", "xlsx", "xls", "pdf", "docx", "doc"] {
        assert!(
            is_allowed_display_artifact_extension(&format!("file.{ext}")),
            "{ext} 应在展示白名单内"
        );
    }
    // 大写扩展名归一放行
    assert!(is_allowed_display_artifact_extension("DATA.JSON"));
    // 脚本类：写入放行但展示剔除（ADR-044）
    for ext in ["ts", "tsx", "js", "py", "pyc"] {
        assert!(
            !is_allowed_display_artifact_extension(&format!("file.{ext}")),
            "{ext} 脚本类不应展示给用户"
        );
    }
    // 非白名单类型拒绝
    for bad in ["file.env", "file.db", "file", "file.txt", "noext"] {
        assert!(
            !is_allowed_display_artifact_extension(bad),
            "{bad} 不应在展示白名单内"
        );
    }
}

// ── file_suffix 文件类型后缀 ──

#[test]
fn 文件类型后缀_去点小写() {
    assert_eq!(file_suffix("data.json"), "json");
    assert_eq!(file_suffix("sub/report.html"), "html");
    assert_eq!(file_suffix("DATA.JSON"), "json", "大写扩展名应归一为小写");
    assert_eq!(file_suffix("noext"), "", "无扩展名返回空串");
    assert_eq!(file_suffix("dir.with.dots/plan.tsx"), "tsx", "取最后一个扩展名");
}

// ── format_file_size 智能单位 ──

#[test]
fn 文件大小智能单位() {
    assert_eq!(format_file_size(0), "0B");
    assert_eq!(format_file_size(50), "50B");
    assert_eq!(format_file_size(1023), "1023B", "小于 1K 直接用 B");
    assert_eq!(format_file_size(1024), "1K");
    assert_eq!(format_file_size(32768), "32K");
    assert_eq!(format_file_size(64 * 1024 * 1024), "64M");
    assert_eq!(format_file_size(50 * 1024 * 1024 * 1024), "50G");
    assert_eq!(format_file_size(1536), "1.5K", "小于 10 的单位保留一位小数");
}
