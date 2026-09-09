//! 产物扩展名白名单——唯一事实源（ADR-043）。
//!
//! `write_file` 写入侧、`media` 读取侧与 agent 产物检测（loop_engine）共用同一份集合，
//! 原字形下沉自 `shared/schema/artifact.rs`（方案 A，用户已确认），集中托管避免规则漂移。

use std::path::Path;

/// 产物类型白名单（write_file 写入白名单与 media 读取白名单是同一份集合；
/// 原名 schema/artifact.rs 私有，下沉时统一命名）
pub const ALLOWED_ARTIFACT_EXTENSIONS: &[&str] = &[
    "md", "json", "html", "ts", "tsx", "js", "svg", "pptx", "py", "pyc", "ppt", "xlsx", "xls",
    "pdf", "docx", "doc",
];

/// 扩展名是否在 ALLOWED_ARTIFACT_EXTENSIONS 白名单内（write_file 写入校验 + media 读取校验共用）
pub fn is_allowed_artifact_extension(path: &str) -> bool {
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    ALLOWED_ARTIFACT_EXTENSIONS.contains(&ext.as_str())
}
