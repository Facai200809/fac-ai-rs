//! 技能压缩包导入策略（ADR-043）——上传扩展名白名单 + 元数据跳过黑名单唯一事实源。
//!
//! 原 gateway `skill.rs` 与 worker `skill_import.rs` 各持一份内容一致的扩展名白名单
//! （删除前逐项核对一致），合并为一份避免双向漂移；压缩包内元数据垃圾（`__MACOSX/` 目录、
//! `._` 资源分支）静默跳过规则同步集中。
//!
//! 配置化：各清单默认硬编码常量；config.toml `[policy]` 段可覆盖（见 `super::PolicyConfig`）。

use std::sync::LazyLock;

/// 技能上传文件扩展名白名单（gateway 预览/上传与 worker 解压落盘共用同一份）
///
/// 2026-09-18 扩项（ADR-043 修订记录）：新增 `js` / `css` / `less` / `scss` / `jsx`，
/// 补齐前端类技能所需的脚本、样式与 JSX 源文件，15 → 20 项。
/// 2026-10-28 扩项：新增 `csv`，支持数据类技能上传逗号分隔值数据文件，20 → 21 项。
pub static SKILL_IMPORT_EXTENSIONS: LazyLock<&'static [&'static str]> = LazyLock::new(|| {
    super::strings_or(
        super::get().map(|c| c.skill_import_extensions.as_slice()),
        &[
            "md", "json", "xls", "xlsx", "ppt", "pptx", "doc", "docx", "ts", "html", "py",
            "sh", "swift", "tsx", "xsd", "js", "css", "less", "scss", "jsx", "csv",
        ],
    )
});

/// 压缩包内静默跳过条目的路径前缀黑名单（如 `__MACOSX/` 整目录）
pub static SKIP_PATH_PREFIXES: LazyLock<&'static [&'static str]> =
    LazyLock::new(|| super::strings_or(super::get().map(|c| c.skip_path_prefixes.as_slice()), &["__MACOSX/"]));
/// 文件名以该前缀开头的条目视为 AppleDouble 资源分支，静默跳过
pub static SKIP_FILENAME_LEADING_DOTS: LazyLock<&'static [&'static str]> = LazyLock::new(|| {
    super::strings_or(super::get().map(|c| c.skip_filename_leading_dots.as_slice()), &["._"])
});
/// 文件名完全匹配即静默跳过（macOS Finder 元数据，如 `.DS_Store` 无扩展名且不在白名单）
pub static SKIP_FILENAMES: LazyLock<&'static [&'static str]> =
    LazyLock::new(|| super::strings_or(super::get().map(|c| c.skip_filenames.as_slice()), &[".DS_Store"]));

/// 扩展名是否在白名单内（入参需已是小写扩展名）
pub fn is_allowed_import_extension(ext_lower: &str) -> bool {
    SKILL_IMPORT_EXTENSIONS.contains(&ext_lower)
}

/// 是否应静默跳过（元数据垃圾，不拒绝、不写入）
///
/// 匹配规则：
/// - 全路径以 `__MACOSX/` 开头 → 全目录静默跳过
/// - 文件名以 `._` 开头 → AppleDouble 资源分支，静默跳过
/// - 文件名完全匹配 `.DS_Store` → macOS Finder 元数据，静默跳过
pub fn should_skip(raw_name: &str) -> bool {
    if SKIP_PATH_PREFIXES.iter().any(|p| raw_name.starts_with(p)) {
        return true;
    }
    if let Some(file_name) = std::path::Path::new(raw_name).file_name() {
        let file_name = file_name.to_string_lossy();
        if SKIP_FILENAMES.contains(&file_name.as_ref()) {
            return true;
        }
        if SKIP_FILENAME_LEADING_DOTS.iter().any(|d| file_name.starts_with(d)) {
            return true;
        }
    }
    false
}