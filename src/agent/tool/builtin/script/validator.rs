//! 脚本静态安全校验（步骤 7 防线 2）
//!
//! [`ScriptValidator`] 在脚本执行前做静态扫描，拦截已知恶意模式：
//! - 禁止的 Deno API（进程创建、端口监听、环境变量读取等）
//! - 动态 import 和 eval
//! - 未授权的依赖（通过 [`DependencyAllowlist`]）
//! - 越权路径访问（路径字面量超出 workspace 边界）
//!
//! # 已知局限
//! 当前使用正则匹配而非 AST 解析。正则简单快速，但可能误判
//! （如注释中出现的 `eval(` 会触发告警）。
//! 未来可引入 swc（Deno 的 TS 解析器）做 AST 级分析。
//!
//! 测试覆盖在 `src/test/unit/script_runtime.rs`。
// selfcheck:ignore-coverage
// selfcheck:ignore-unwrap
// 静态正则构造：Regex::new(...).expect("内置正则不会编译失败")——正则均为字面量，
// 编译期错误即编程错误，expect 为安全惯用法（运行期不可能失败）

use std::path::{Path, PathBuf};

use regex::Regex;

use super::allowlist::DependencyAllowlist;
use crate::shared::schema::artifact::resolve_workspace_path;

use std::sync::LazyLock;

/// 脚本静态校验器
///
/// 内部正则用 `LazyLock` 编译一次后复用。
pub struct ScriptValidator {
    /// 禁止的 API 调用模式（正则 + 原因说明）
    forbidden_patterns: Vec<(&'static Regex, &'static str)>,
    /// 依赖白名单
    allowlist: DependencyAllowlist,
}

// ── 编译期正则（LazyLock 保证只编译一次）──

static RE_PROCESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Deno\.(run|Command)").expect("内置正则不会编译失败"));
static RE_LISTEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Deno\.(listen|serve)").expect("内置正则不会编译失败"));
static RE_DYNAMIC_IMPORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"import\s*\(").expect("内置正则不会编译失败"));
static RE_EVAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\beval\s*\(").expect("内置正则不会编译失败"));
static RE_ENV: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Deno\.env").expect("内置正则不会编译失败"));
static RE_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:import\s+.*?\s+from\s+|import\s+)\s*["']([^"']+)["']"#)
        .expect("内置正则不会编译失败")
});
static RE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"["']([./][^"']*)["']"#).expect("内置正则不会编译失败")
});

/// run_script 允许执行的脚本扩展名（.ts / .tsx / .js，Deno 三种均可运行）
const ALLOWED_SCRIPT_EXTENSIONS: [&str; 3] = ["ts", "tsx", "js"];

impl ScriptValidator {
    /// 创建校验器，内置默认禁止模式和依赖白名单
    pub fn new() -> Self {
        Self {
            forbidden_patterns: vec![
                (&*RE_PROCESS, "禁止进程创建"),
                (&*RE_LISTEN, "禁止端口监听"),
                (&*RE_DYNAMIC_IMPORT, "禁止动态 import"),
                (&*RE_EVAL, "禁止 eval"),
                (&*RE_ENV, "禁止读取环境变量"),
            ],
            allowlist: DependencyAllowlist::new(),
        }
    }

    /// 校验脚本
    ///
    /// 返回 `Ok(())` 表示通过，`Err(violations)` 表示有违规项（每项为人类可读的描述）。
    ///
    /// # 参数
    /// - `code`：脚本源码
    /// - `workspace`：允许的文件访问根目录（per-conversation 隔离路径）
    pub fn validate(&self, code: &str, workspace: &Path) -> Result<(), Vec<String>> {
        let mut violations = Vec::new();

        // 1. 检查禁止的 API 模式
        for (pattern, reason) in &self.forbidden_patterns {
            if pattern.is_match(code) {
                violations.push(format!("检测到违规：{reason}"));
            }
        }

        // 2. 检查 import 是否在白名单
        for import in self.extract_imports(code) {
            if !self.allowlist.is_allowed(&import) {
                violations.push(format!("未授权的依赖：{import}"));
            }
        }

        // 3. 检查路径引用是否在 workspace 内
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

    /// 校验并解析 run_script 的 `file_path`，返回 workspace 内的绝对路径
    ///
    /// 两道约束（与内容静态校验分离，读取文件前执行）：
    /// - 扩展名仅允许 `.ts` / `.tsx` / `.js`
    /// - 路径必须位于 workspace 内（相对路径或 workspace 内绝对路径，拒绝 `..` 穿越与越权绝对路径）
    pub fn resolve_script_path(&self, file_path: &str, workspace: &Path) -> Result<PathBuf, String> {
        let ext = Path::new(file_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !ALLOWED_SCRIPT_EXTENSIONS.contains(&ext.as_str()) {
            return Err(format!("仅允许运行 .ts / .tsx / .js 脚本文件，收到：{file_path}"));
        }
        resolve_workspace_path(workspace, file_path)
            .ok_or_else(|| format!("脚本路径越界，仅允许 workspace 内文件：{file_path}"))
    }

    /// 从代码中提取所有 import 路径
    fn extract_imports(&self, code: &str) -> Vec<String> {
        RE_IMPORT
            .captures_iter(code)
            .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_string()))
            .collect()
    }

    /// 提取代码中以 `./` 或 `/` 开头的路径字面量（单引号或双引号内）
    ///
    /// 用于检测脚本是否尝试访问 workspace 外的文件。
    fn extract_path_literals(&self, code: &str) -> Vec<String> {
        RE_PATH
            .captures_iter(code)
            .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_string()))
            .collect()
    }

    /// 判断路径是否在 workspace 内（规范化后做前缀比较）
    ///
    /// 接受相对路径（如 `./data/file.csv`）和 workspace 子目录，
    /// 拒绝绝对路径（`/etc/passwd`）和上级目录穿越（`../../../etc`）。
    fn is_within_workspace(&self, path: &str, workspace: &Path) -> bool {
        // 绝对路径（非 workspace 开头）一律拒绝
        if path.starts_with('/') {
            return false;
        }

        // 检测上级目录穿越
        if path.contains("..") {
            return false;
        }

        // 相对路径在 workspace 内（规范化拼接后检查前缀）
        let resolved = workspace.join(path);
        // canonicalize 可能失败（路径不存在），此时放宽判断
        match resolved.canonicalize() {
            Ok(abs) => {
                let ws_abs = workspace.canonicalize().unwrap_or_else(|_| workspace.to_path_buf());
                abs.starts_with(&ws_abs)
            }
            // 路径不存在时，只要不含 `..` 且不以 `/` 开头，视为安全
            Err(_) => true,
        }
    }
}

impl Default for ScriptValidator {
    fn default() -> Self {
        Self::new()
    }
}
