//! 脚本类型扩展名白名单（ADR-043）——唯一事实源。
//!
//! `run_script_by_deno` 与 `run_python_script` 各自可执行的脚本扩展名
//! （原为 script/validator.rs 与 python/validator.rs 内的本地常量，集中托管）。
//!
//! 配置化：默认硬编码常量；config.toml `[policy]` 段可覆盖（见 `super::PolicyConfig`）。

use std::sync::LazyLock;

/// Deno（run_script_by_deno）允许执行的脚本扩展名（.ts / .tsx / .js，Deno 三种均可运行）
pub static DENO_ALLOWED_SCRIPT_EXTENSIONS: LazyLock<&'static [&'static str]> = LazyLock::new(|| {
    super::strings_or(
        super::get().map(|c| c.deno_allowed_script_extensions.as_slice()),
        &["ts", "tsx", "js"],
    )
});
/// Python（run_python_script）允许执行的脚本扩展名（.py）
pub static PY_ALLOWED_SCRIPT_EXTENSIONS: LazyLock<&'static [&'static str]> = LazyLock::new(|| {
    super::strings_or(super::get().map(|c| c.py_allowed_script_extensions.as_slice()), &["py", "pyc"])
});