//! 依赖白名单——允许 import 的模块（步骤 7 防线 1）
//!
//! 脚本中 `import` 语句引用的模块必须在本白名单内，
//! 未授权的 import 在静态校验阶段直接拒绝执行。
//!
//! 白名单包含两类：
//! - 外部依赖：`jsr:@std/*` 标准库、白名单三方库（`npm:*`）、Node 内置模块（`node:*`）等前缀
//! - 本地相对导入：以 `./` 开头的 workspace 内文件相互引用（如 `./slide-01.ts`）。
//!   这类导入属于 workspace 本地文件，路径边界由 [`super::validator::ScriptValidator`] 的
//!   workspace 路径检查兜底（拒绝 `../` 穿越与绝对路径），且 Deno 运行时 `--allow-read/write`
//!   已把读写锁死在 workspace 内，因此安全放行。
//!
//! 白名单有两层保障：
//! - 层 1：静态校验（[`super::validator::ScriptValidator`]）扫描 import 语句
//! - 层 2：Deno 运行时 flags（`--no-prompt`）禁止交互式权限提升
//!
//! 测试覆盖在 `src/test/unit/script_runtime.rs`。
// selfcheck:ignore-coverage

use std::collections::HashSet;

/// 依赖白名单——允许 import 的模块前缀/精确名
pub struct DependencyAllowlist {
    /// 允许的 import 前缀（前缀匹配）
    allowed: HashSet<String>,
}

impl DependencyAllowlist {
    /// 创建默认白名单
    ///
    /// 包含 Deno 官方标准库和常用三方库。
    /// 后续可从 AppConfig 扩展。
    pub fn new() -> Self {
        let allowed = HashSet::from([
            // 本地 workspace 相对导入（以 ./ 开头，路径边界由 ScriptValidator 第 3 步保证）
            "./".to_string(),
            // Deno 官方标准库（前缀匹配）
            "jsr:@std/".to_string(),
            // 白名单三方库
            "npm:csv-parse".to_string(),
            "npm:csv-stringify".to_string(),
            "npm:date-fns".to_string(),
            "npm:node-forge".to_string(),
            // HTML / XML 解析（爬虫场景常用）
            "npm:linkedom".to_string(),
            "npm:cheerio".to_string(),
            // Office 文档生成（PPTX 场景，预装进 Deno 缓存，Deno 内部自动解析传递依赖）
            "npm:pptxgenjs".to_string(),
            // Node.js 内置模块（Deno 兼容层）
            "node:".to_string(),
        ]);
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
