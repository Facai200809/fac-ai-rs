//! 策略清单（白名单 / 黑名单）唯一事实源——ADR-043。
//!
//! 本模块为共享层**叶子**：零跨模块依赖（仅用标准库 + serde，不引用 `shared` 内任何其他模块），
//! 供应用层（agent / gateway / worker）及各业务模块按需 `use crate::shared::policy::...` 引用。
//!
//! 范围（用户敲定）：
//! - 产物扩展名白名单（write_file / media / 产物检测共用）
//! - 脚本类型扩展名白名单（Deno `.ts/.tsx/.js`、Python `.py`）与 `run_skill_script` 命令路由
//! - 三方库白名单（Deno 依赖、Python 预装库）
//! - 黑名单（Python 禁模块 / 禁 API、技能压缩包跳过条目）
//! - 技能上传扩展名去重合并
//!
//! 凡进入工具 `description`（提示词）的清单，由本模块拼接生成，与运行时判定同源、
//! 避免双源脱节。
//!
//! 配置化（用户敲定）：各清单默认仍是硬编码常量；启动时若 config.toml 提供了 `[policy]` 段，
//! 则通过 [`init`] 把覆盖值写入全局寄存器，各 [`LazyLock`] 首次求值读取覆盖值，缺省回退硬编码。
//! 仅支持配置文件 + 重启生效，不做 DB / 网页 / 动态加载驱动。

pub mod artifact;
pub mod dependency;
pub mod python;
pub mod script;
pub mod skill_import;
pub mod skill_script;

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// config.toml `[policy]` 段：集中承载所有清单覆盖值。
///
/// 字段名与 TOML 键为 kebab-case 对应（依托 `rename_all`）。`Vec<(String, String)>` 表
/// 在 TOML 中写为二元组数组，如 `extension-route = [["py","uv"], ...]`。
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct PolicyConfig {
    /// 技能上传文件扩展名白名单（覆盖 [`skill_import::SKILL_IMPORT_EXTENSIONS`]）
    pub skill_import_extensions: Vec<String>,
    /// 压缩包内整目录静默跳过的前缀黑名单（覆盖 [`skill_import::SKIP_PATH_PREFIXES`]）
    pub skip_path_prefixes: Vec<String>,
    /// 文件名前缀 AppleDouble 资源分支静默跳过（覆盖 [`skill_import::SKIP_FILENAME_LEADING_DOTS`]）
    pub skip_filename_leading_dots: Vec<String>,
    /// 文件名完全匹配即静默跳过（覆盖 [`skill_import::SKIP_FILENAMES`]）
    pub skip_filenames: Vec<String>,
    /// Deno 可执行脚本扩展名（覆盖 [`script::DENO_ALLOWED_SCRIPT_EXTENSIONS`]）
    pub deno_allowed_script_extensions: Vec<String>,
    /// Python 可执行脚本扩展名（覆盖 [`script::PY_ALLOWED_SCRIPT_EXTENSIONS`]）
    pub py_allowed_script_extensions: Vec<String>,
    /// 产物/文件类型白名单（覆盖 [`artifact::ALLOWED_ARTIFACT_EXTENSIONS`]）
    pub allowed_artifact_extensions: Vec<String>,
    /// 展示侧需排除的脚本类扩展名（覆盖 [`artifact::SCRIPT_DISPLAY_EXCLUDED_EXTENSIONS`]）
    pub script_display_excluded_extensions: Vec<String>,
    /// Deno 三方库白名单（覆盖 [`dependency::DENO_ALLOWLIST_TABLE`]）
    pub deno_allowlist_table: Vec<(String, String)>,
    /// 非 npm import 前缀（覆盖 [`dependency::STATIC_PREFIXES`]）
    pub static_prefixes: Vec<String>,
    /// Python 预装白名单库表（覆盖 [`python::PY_PREINSTALL_TABLE`]）
    pub py_preinstall_table: Vec<(String, String)>,
    /// Python 禁止 imported 的危险模块名（覆盖 [`python::FORBIDDEN_IMPORTS`]）
    pub py_forbidden_imports: Vec<String>,
    /// Python 禁止的 API 调用模式（正则 + 原因）（覆盖 [`python::FORBIDDEN_PATTERNS`]）
    pub py_forbidden_patterns: Vec<(String, String)>,
    /// `run_skill_script` 本机允许命令白名单（覆盖 [`skill_script::ALLOWED_PROGRAMS`]）
    pub allowed_programs: Vec<String>,
    /// 扩展名 → 命令 路由表（覆盖 [`skill_script::EXTENSION_ROUTE`]）
    pub extension_route: Vec<(String, String)>,
    /// 扩展名 → 脚本类型标注表（覆盖 [`skill_script::SCRIPT_LANG_GLOSS`]）
    pub script_lang_gloss: Vec<(String, String)>,
}

/// 全局策略寄存器（进程级，仅 `init` 写一次，之后只读）。
///
/// 未调用 `init`（或缺省 None）时保持空——各 `LazyLock` 因此回退到硬编码默认值。
static REGISTRY: OnceLock<PolicyConfig> = OnceLock::new();

/// 启动时注入配置覆盖值（`config.policy`）。缺省 `None` 则不动寄存器，维持硬编码回退。
///
/// 必须在任何策略清单首次被读取之前调用（`cli::run` 内、配置加载后）；`OnceLock` 保证
/// 进程内仅生效一次，重复调用静默忽略。
pub fn init(config: Option<&PolicyConfig>) {
    if let Some(c) = config {
        let _ = REGISTRY.set(c.clone());
    }
}

/// 读取全局策略寄存器；未配置（未 `init`）时返回 `None`，调用方据此回退硬编码默认值。
pub fn get() -> Option<&'static PolicyConfig> {
    REGISTRY.get()
}

/// 把"配置覆盖字符串清单"转成 `'static` 切片；无覆盖时回退默认硬编码清单。
///
/// 覆盖值经 `Box::leak` 提升为 `'static`（进程生命周期，一次求值后不再释放）。
pub fn strings_or(
    override_list: Option<&'static [String]>,
    default: &'static [&'static str],
) -> &'static [&'static str] {
    match override_list {
        Some(items) if !items.is_empty() => Box::leak(
            items
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        _ => default,
    }
}

/// 把"配置覆盖二元组表"转成 `'static` 切片；无覆盖时回退默认硬编码表。
pub fn pairs_or(
    override_table: Option<&'static [(String, String)]>,
    default: &'static [(&'static str, &'static str)],
) -> &'static [(&'static str, &'static str)] {
    match override_table {
        Some(items) if !items.is_empty() => Box::leak(
            items
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        _ => default,
    }
}

/// 把一组清单项拼成"、"分隔的人读文本（供 description 提示词拼接使用）
pub fn join_list(items: &[&str]) -> String {
    items.join("、")
}