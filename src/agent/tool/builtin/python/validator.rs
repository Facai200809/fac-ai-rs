//! Python 脚本静态安全校验（ADR-041 前沿防线）
//!
//! [`PythonValidator`] 在脚本执行前做正则快检，拦截已知危险模式：
//! - 禁止 imported 的危险标准库模块（os/subprocess/socket 等，见 [`PythonScriptPolicy`]）
//! - 动态执行 / 环境 API（eval / exec / __import__ / globals / os.system 等）
//! - 越权路径访问（路径字面量超出 workspace 边界）
//!
//! # 与 Deno 版 [crate::agent::tool::builtin::script::validator::ScriptValidator] 的异同
//! - 同：均为正则快检（非 AST），零新依赖；已知局限（注释/字符串内危险字符的误判与漏网）
//!   与 Deno 版一致，由 venv 缺包拦截兜底（ADR-041 决策 4）。
//! - 异：import 策略用**禁止黑名单**而非白名单——Python venv 只装白名单库，
//!   未授权库 import 自然失败，不必维护"允许库列表"。
//!
//! 测试覆盖在 `src/test/unit/python_tool.rs`。
// selfcheck:ignore-coverage
// selfcheck:ignore-unwrap
// 静态正则构造：Regex::new(...).expect("内置正则不会编译失败")——正则均为字面量，
// 编译期错误即编程错误，expect 为安全惯用法（运行期不可能失败）

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use super::PythonScriptPolicy;
use crate::shared::policy::script::PY_ALLOWED_SCRIPT_EXTENSIONS;
use crate::shared::schema::artifact::resolve_workspace_path;

// ── 编译期正则（LazyLock 保证只编译一次）──

/// 提取 `import xxx` / `from xxx import ...` 的根模块名
static RE_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?:^|\n)\s*(?:import|from)\s+(?:\.*)([A-Za-z_][A-Za-z0-9_]*)"#,
    )
    .expect("内置正则不会编译失败")
});

/// 提取代码中以 `./` 或 `/` 开头的路径字面量（单引号或双引号内）
///
/// 用于检测脚本是否尝试访问 workspace 外的文件。
static RE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"["']([./][^"']*)["']"#).expect("内置正则不会编译失败")
});

/// Python 脚本静态校验器（正则快检，与 Deno ScriptValidator 对称）
pub struct PythonValidator {
    /// 校验策略（禁止 import 黑名单 + 禁止 API 模式）
    policy: PythonScriptPolicy,
}

impl PythonValidator {
    /// 创建校验器，内置默认禁止策略
    pub fn new() -> Self {
        Self {
            policy: PythonScriptPolicy::new(),
        }
    }

    /// 校验 Python 脚本源码
    ///
    /// 返回 `Ok(())` 表示通过，`Err(violations)` 表示有违规项（每项为人类可读描述）。
    ///
    /// # 参数
    /// - `code`：脚本源码
    /// - `workspace`：允许的文件访问根目录（per-conversation 隔离路径）
    pub fn validate(&self, code: &str, workspace: &Path) -> Result<(), Vec<String>> {
        let mut violations = Vec::new();

        // 1. 禁止 API 模式扫描（动态执行 / 环境 / pip）
        for (pattern, reason) in &self.policy.forbidden_patterns {
            // 规则来自 PythonScriptPolicy（&'static str 字面量），此处每次编译。
            // 因调用频率低（每次脚本执行一次），不做 LazyLock 缓存，保持策略单一来源。
            if let Ok(re) = Regex::new(pattern)
                && re.is_match(code)
            {
                violations.push(format!("检测到违规：{reason}"));
            }
        }

        // 2. import 黑名单检查（根模块名命中即拒绝）
        for import in self.extract_imports(code) {
            let root = import.split('.').next().unwrap_or(&import);
            if self.policy.forbidden_imports.contains(&root) {
                violations.push(format!("禁止导入危险模块：{import}"));
            }
        }

        // 3. 路径字面量置于 workspace 内（复用 is_safe_relative_path / resolve_workspace_path）
        for path_literal in self.extract_path_literals(code) {
            if !self.is_within_workspace(&path_literal, workspace) {
                violations.push(format!("越权路径访问：{path_literal}"));
            }
        }

        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }

    /// 校验并解析 run_python_script 的 `file_path`，返回 workspace 内绝对路径
    ///
    /// 两道约束（与内容静态校验分离，读取文件前执行）：
    /// - 扩展名仅允许 `.py`
    /// - 路径必须位于 workspace 内（复用 `resolve_workspace_path`，拒绝越权）
    pub fn resolve_script_path(&self, file_path: &str, workspace: &Path) -> Result<PathBuf, String> {
        let ext = Path::new(file_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !PY_ALLOWED_SCRIPT_EXTENSIONS.contains(&ext.as_str()) {
            return Err(format!("仅允许运行 .py 脚本文件，收到：{file_path}"));
        }
        resolve_workspace_path(workspace, file_path)
            .ok_or_else(|| format!("脚本路径越界，仅允许 workspace 内文件：{file_path}"))
    }

    /// 从代码中提取所有 import 的根模块名
    fn extract_imports(&self, code: &str) -> Vec<String> {
        RE_IMPORT
            .captures_iter(code)
            .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_string()))
            .collect()
    }

    /// 提取代码中以 `./` 或 `/` 开头的路径字面量（单引号或双引号内）
    fn extract_path_literals(&self, code: &str) -> Vec<String> {
        RE_PATH
            .captures_iter(code)
            .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_string()))
            .collect()
    }

    /// 判断路径字面量是否在 workspace 内
    ///
    /// 沿用 Deno 版语义：相对安全路径（`./data.csv`）放行，
    /// 绝对路径（`/etc/passwd`）与上级穿越（`../x`）拒绝。
    /// 由 `resolve_workspace_path` 提供判定（内部复用 `is_safe_relative_path`）。
    fn is_within_workspace(&self, path: &str, workspace: &Path) -> bool {
        resolve_workspace_path(workspace, path).is_some()
    }
}

impl Default for PythonValidator {
    fn default() -> Self {
        Self::new()
    }
}