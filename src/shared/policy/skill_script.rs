//! `run_skill_script` 命令路由白名单（ADR-043）——唯一事实源。
//!
//! 本机允许执行的命令白名单与"扩展名 → 命令"路由表（原 `skill_script.rs` 本地常量，
//! 集中托管），便于统一审阅命令边界；提示词脚本类型标注一并同源维护。

/// 本机允许执行的命令白名单（只在本白名单命令间选择，不接受用户任意命令名）
pub const ALLOWED_PROGRAMS: &[&str] = &["uv", "python3", "bash", "swift"];

/// 扩展名 → 命令 路由表（单一来源，供 `command_for` 匹配与提示词拼接）
pub const EXTENSION_ROUTE: &[(&str, &str)] = &[
    ("py", "uv"),     // uv run [--with ...] script
    ("sh", "bash"),   // bash script
    ("swift", "swift"), // swift script
];

/// 扩展名 → 人类可读脚本类型标注（与 [`EXTENSION_ROUTE`] 同源维护，供 description 提示词）
pub const SCRIPT_LANG_GLOSS: &[(&str, &str)] = &[
    ("py", "Python"),
    ("sh", "Bash"),
    ("swift", "Swift"),
];