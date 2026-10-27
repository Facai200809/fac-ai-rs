//! Python 脚本策略（ADR-043）——禁止项黑名单 + 预装库白名单唯一事实源。
//!
//! 与 Deno 版 `DependencyAllowlist`（白名单）不同，Python 侧采用**禁止黑名单**：
//! - Python venv 只预装白名单库，未授权第三方库 `import` 因缺包而天然失败，
//!   故不必维护"允许库列表"（避免与 venv 预装集合脱节，见 ADR-041 决策 4）。
//! - 黑名单聚焦**危险标准库模块**（os/subprocess/socket/pty 等）与**动态执行/进程环境 API**。
//!
//! [`PY_PREINSTALL_TABLE`] 为预装库白名单（供 `run_python_script` 的 description 拼接），
//! 与 `scripts/deploy.sh` 的 `PY_WHITELIST_PKGS`（bash）同源——跨语言无法共享，
//! 改动本表时需双端同步（ADR-043 标注）。差异仅一处：`et-xmlfile` 是 openpyxl 的
//! 传递依赖，部署侧显式钉版本，本表不单独提示（不作为可直接 import 的库宣传）。

use std::sync::LazyLock;

/// 预装白名单库表（包名, 导入名标注）——唯一事实源，供 description 拼接；
/// 与 `scripts/deploy.sh::PY_WHITELIST_PKGS` 保持同步（该清单另含 et-xmlfile 传递依赖），
/// 改动需双端同步。
pub static PY_PREINSTALL_TABLE: LazyLock<&'static [(&'static str, &'static str)]> = LazyLock::new(|| {
    super::pairs_or(
        super::get().map(|c| c.py_preinstall_table.as_slice()),
        &[
            ("pandas", ""),
            ("numpy", ""),
            ("openpyxl", ""),
            ("python-docx", "docx"),
            ("pypdf", ""),
            ("requests", ""),
            // 2026-10-27 扩容（ADR-041 决策 3 修订）：文档/图表/校验类
            ("jinja2", ""),
            ("matplotlib", ""),
            ("pillow", "PIL"),
            ("python-pptx", "pptx"),
            ("lxml", ""),
            ("XlsxWriter", "xlsxwriter"),
            ("pydantic", ""),
        ],
    )
});

/// 禁止 imported 的危险模块名黑名单（精确匹配根模块名或其前缀，命中即拒绝）
pub static FORBIDDEN_IMPORTS: LazyLock<&'static [&'static str]> = LazyLock::new(|| {
    super::strings_or(
        super::get().map(|c| c.py_forbidden_imports.as_slice()),
        &[
            "subprocess", "os", "socket", "pty", "ctypes", "importlib", "builtins", "imp",
        ],
    )
});

/// 禁止的 API 调用模式黑名单（正则 + 原因），命中即拒绝
pub static FORBIDDEN_PATTERNS: LazyLock<&'static [(&'static str, &'static str)]> = LazyLock::new(|| {
    super::pairs_or(
        super::get().map(|c| c.py_forbidden_patterns.as_slice()),
        &[
            // 动态执行
            (r"\beval\s*\(", "禁止 eval"),
            (r"\bexec\s*\(", "禁止 exec"),
            (r"\bexecfile\s*\(", "禁止 execfile"),
            (r"\b__import__\s*\(", "禁止动态导入 __import__"),
            (r"\bcompile\s*\(", "禁止动态编译 compile"),
            (r"\bglobals\s*\(", "禁止 globals()"),
            (r"\blocals\s*\(", "禁止 locals()"),
            // OS 命令 / 环境读取（os 被禁 import 后本组为纵深兜底）
            (r"os\.system\s*\(", "禁止 os.system"),
            (r"os\.popen\s*\(", "禁止 os.popen"),
            (r"os\.environ", "禁止读取环境变量"),
            // 包管理（不给 pip install 权限兜底）
            (r"\bpip\b.*\b(install|main|console_scripts)\b", "禁止调用 pip"),
        ],
    )
});

/// Python 脚本校验策略——禁止项集中定义
pub struct PythonScriptPolicy {
    /// 禁止 imported 的危险模块名（精确匹配根模块名或其前缀，命中即拒绝）
    pub forbidden_imports: Vec<&'static str>,
    /// 禁止的 API 调用模式（正则 + 原因说明），命中即拒绝
    pub forbidden_patterns: Vec<(&'static str, &'static str)>,
}

impl PythonScriptPolicy {
    /// 创建策略（禁止项由 [`FORBIDDEN_IMPORTS`] / [`FORBIDDEN_PATTERNS`] 单一来源）
    ///
    /// 禁止：
    /// - 危险模块：os / subprocess / socket / pty / ctypes 等（进程、网络底层、动态能力）
    /// - 动态执行与环境 API：eval / exec / execfile / __import__ / compile / globals / locals
    ///
    /// 注意：**不**禁止 `sys` / `resource`——它们是解释器接口与资源边界查询，
    /// 无进程创建/网络/越权能力，数据处理脚本高频使用（如 sys.argv/stdout），
    /// 禁止纯属误伤。资源限制由 runner 引导码 `resource.setrlimit` 承担，脚本自调无害。
    pub fn new() -> Self {
        Self {
            forbidden_imports: FORBIDDEN_IMPORTS.iter().copied().collect(),
            forbidden_patterns: FORBIDDEN_PATTERNS.iter().copied().collect(),
        }
    }
}

impl Default for PythonScriptPolicy {
    fn default() -> Self {
        Self::new()
    }
}