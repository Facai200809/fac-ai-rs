//! Deno 依赖白名单（ADR-043）——唯一事实源。
//!
//! 脚本中 `import` 引用的模块必须在本白名单内，未授权 import 在静态校验阶段直接拒绝。
//! 白名单含三类：
//! - 本地相对导入（`./`，workspace 内文件相互引用，路径边界由 ScriptValidator 兜底）
//! - Deno 标准库（`jsr:@std/` 前缀匹配）
//! - 白名单三方库（`npm:*`，见 [`DENO_ALLOWLIST_TABLE`] 与 Node 内置模块 `node:*`）
//!
//! 单一来源：npm 三方库由 [`DENO_ALLOWLIST_TABLE`]（含人读标注）构造机器集合并喂提示词，
//! 其余前缀由 [`STATIC_PREFIXES`] 补充；改表即同时生效于判定与 description（ADR-043 提示词拼接）。

use std::collections::HashSet;
use std::sync::LazyLock;

/// 白名单三方库人读标注表（前缀, 中文说明）——npm:* 白名单的**唯一事实源**，
/// 兼用于 `run_script_by_deno` 的 description 提示词拼接（ADR-043）。
pub static DENO_ALLOWLIST_TABLE: LazyLock<&'static [(&'static str, &'static str)]> = LazyLock::new(|| {
    super::pairs_or(
        super::get().map(|c| c.deno_allowlist_table.as_slice()),
        &[
            ("npm:pptxgenjs", "PPTX 生成"),
            ("npm:sheetjs", "Excel 读写"),
            ("npm:exceljs", "Excel 读写"),
            ("npm:csv-parse", "CSV 解析"),
            ("npm:csv-stringify", "CSV 生成"),
            ("npm:date-fns", "日期处理"),
            ("npm:node-forge", "加密/证书"),
            ("npm:linkedom", "HTML/XML 解析"),
            ("npm:cheerio", "HTML/XML 解析"),
        ],
    )
});

/// 非 npm 前缀（本地相对导入 / Deno 标准库 / Node 内置模块）——仅参与运行时判定，
/// 不参与提示词表述（其中 `jsr:@std/*` 与 `node:fs 等 Node 内置模块` 由 description 固定文案承载）
pub static STATIC_PREFIXES: LazyLock<&'static [&'static str]> =
    LazyLock::new(|| super::strings_or(super::get().map(|c| c.static_prefixes.as_slice()), &["./", "jsr:@std/", "node:"]));

/// 依赖白名单——允许 import 的模块前缀/精确名
pub struct DependencyAllowlist {
    /// 允许的 import 前缀（前缀匹配）
    allowed: HashSet<String>,
}

impl DependencyAllowlist {
    /// 创建默认白名单（由 [`DENO_ALLOWLIST_TABLE`] 与 [`STATIC_PREFIXES`] 构造，单一来源）
    pub fn new() -> Self {
        let mut allowed = HashSet::new();
        // npm 三方库：由人读表单向机器集合（单一来源，改表即改判定）
        for (prefix, _gloss) in DENO_ALLOWLIST_TABLE.iter() {
            allowed.insert((*prefix).to_string());
        }
        // 本地相对导入 / Deno 标准库 / Node 内置模块
        for prefix in STATIC_PREFIXES.iter() {
            allowed.insert((*prefix).to_string());
        }
        Self { allowed }
    }

    /// 检查 import 路径是否允许（前缀匹配）
    pub fn is_allowed(&self, import_path: &str) -> bool {
        self.allowed.iter().any(|prefix| import_path.starts_with(prefix))
    }
}

impl Default for DependencyAllowlist {
    fn default() -> Self {
        Self::new()
    }
}