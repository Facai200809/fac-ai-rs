//! 脚本类型扩展名白名单（ADR-043）——唯一事实源。
//!
//! `run_script_by_deno` 与 `run_python_script` 各自可执行的脚本扩展名
//! （原为 script/validator.rs 与 python/validator.rs 内的本地常量，集中托管）。

/// Deno（run_script_by_deno）允许执行的脚本扩展名（.ts / .tsx / .js，Deno 三种均可运行）
pub const DENO_ALLOWED_SCRIPT_EXTENSIONS: &[&str] = &["ts", "tsx", "js"];
/// Python（run_python_script）允许执行的脚本扩展名（.py）
pub const PY_ALLOWED_SCRIPT_EXTENSIONS: &[&str] = &["py", "pyc"];