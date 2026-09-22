//! `run_skill_script` 命令路由白名单（ADR-043）——唯一事实源。
//!
//! 本机允许执行的命令白名单与"扩展名 → 命令"路由表（原 `skill_script.rs` 本地常量，
//! 集中托管），便于统一审阅命令边界；提示词脚本类型标注一并同源维护。
//!
//! 配置化：默认硬编码常量；config.toml `[policy]` 段可覆盖（见 `super::PolicyConfig`）。

use std::sync::LazyLock;

/// 本机允许执行的命令白名单（只在本白名单命令间选择，不接受用户任意命令名）
pub static ALLOWED_PROGRAMS: LazyLock<&'static [&'static str]> =
    LazyLock::new(|| super::strings_or(super::get().map(|c| c.allowed_programs.as_slice()), &["uv", "python3", "bash", "swift"]));

/// 扩展名 → 命令 路由表（单一来源，供 `command_for` 匹配与提示词拼接）
pub static EXTENSION_ROUTE: LazyLock<&'static [(&'static str, &'static str)]> = LazyLock::new(|| {
    super::pairs_or(
        super::get().map(|c| c.extension_route.as_slice()),
        &[
            ("py", "uv"),       // uv run [--with ...] script
            ("sh", "bash"),     // bash script
            ("swift", "swift"), // swift script
        ],
    )
});

/// 扩展名 → 人类可读脚本类型标注（与 [`EXTENSION_ROUTE`] 同源维护，供 description 提示词）
pub static SCRIPT_LANG_GLOSS: LazyLock<&'static [(&'static str, &'static str)]> = LazyLock::new(|| {
    super::pairs_or(
        super::get().map(|c| c.script_lang_gloss.as_slice()),
        &[
            ("py", "Python"),
            ("sh", "Bash"),
            ("swift", "Swift"),
        ],
    )
});