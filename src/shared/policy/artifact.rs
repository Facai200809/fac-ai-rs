//! 产物扩展名白名单——唯一事实源（ADR-043）。
//!
//! 这里维护**写入侧**扩展名集合 `ALLOWED_ARTIFACT_EXTENSIONS`（`write_file` / `edit_file` / `media`
//! 读取共用基础判定），并派生**展示侧**判定 `is_allowed_display_artifact_extension`（agent 产物检测
//! loop_engine 与前端 `/media` 下载展示共用）。
//!
//! 区分理由（ADR-044）：`ts / tsx / js / py / pyc` 属脚本类，允许大模型**写入**，但**不**作为产物
//! 展示给用户。故展示侧 = 写入侧集合 − 脚本类扩展名（派生态，避免第二份常量漂移）。

use std::path::Path;
use std::sync::LazyLock;

/// 产物/文件类型白名单（write_file 写入 + edit_file 编辑 + media 读取共用；
/// 原名 schema/artifact.rs 私有，下沉时统一命名）。含脚本类扩展名，允许大模型写入。
///
/// `csv` 于 2026-09-29 纳入（此前缺项导致 `/upload` 传表格数据恒 422）：它既是常见数据产物，
/// 也是外部平台开放通道的高频上传类型（`docs/external/open-channel-integration-guide.md`）。
pub static ALLOWED_ARTIFACT_EXTENSIONS: LazyLock<&'static [&'static str]> = LazyLock::new(|| {
    super::strings_or(
        super::get().map(|c| c.allowed_artifact_extensions.as_slice()),
        &[
            "md", "json", "html", "ts", "tsx", "js", "svg", "pptx", "py", "pyc", "ppt", "xlsx", "xls",
            "pdf", "docx", "doc", "csv",
        ],
    )
});

/// 展示侧需排除的脚本类扩展名（写入口径放行、展示口径剔除）。
/// 与 `policy::script` 的 `DENO_ALLOWED_SCRIPT_EXTENSIONS`（ts/tsx/js）+ `PY_ALLOWED_SCRIPT_EXTENSIONS`（py/pyc）语义一致 = 可执行脚本全集合。
static SCRIPT_DISPLAY_EXCLUDED_EXTENSIONS: LazyLock<&'static [&'static str]> = LazyLock::new(|| {
    super::strings_or(
        super::get().map(|c| c.script_display_excluded_extensions.as_slice()),
        &["ts", "tsx", "js", "py", "pyc"],
    )
});

/// 扩展名是否在 ALLOWED_ARTIFACT_EXTENSIONS 白名单内（write_file 写入校验 + media 读取校验共用）
pub fn is_allowed_artifact_extension(path: &str) -> bool {
    lower_ext(path).is_some_and(|ext| ALLOWED_ARTIFACT_EXTENSIONS.contains(&ext.as_str()))
}

/// 扩展名是否在**展示**白名单内（产物收集 walker + `/media` 下载展示共用）。
///
/// = 写入白名单内 且 非脚本类扩展名：脚本类（ts/tsx/js/py/pyc）可写但不出现在产物展示中。
pub fn is_allowed_display_artifact_extension(path: &str) -> bool {
    lower_ext(path)
        .is_some_and(|ext| ALLOWED_ARTIFACT_EXTENSIONS.contains(&ext.as_str()) && !SCRIPT_DISPLAY_EXCLUDED_EXTENSIONS.contains(&ext.as_str()))
}

/// 提取小写化扩展名（无扩展名返回 None；处理大写归一如 DATA.JSON）
fn lower_ext(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}