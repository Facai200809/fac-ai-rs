//! 策略清单（白名单 / 黑名单）唯一事实源——ADR-043。
//!
//! 本模块为共享层**叶子**：零跨模块依赖（仅用标准库，不引用 `shared` 内任何其他模块），
//! 供应用层（agent / gateway / worker）及各业务模块按需 `use crate::shared::policy::...` 引用。
//!
//! 范围（用户敲定，ADR-043）：
//! - 产物扩展名白名单（write_file / media / 产物检测共用）
//! - 脚本类型扩展名白名单（Deno `.ts/.tsx/.js`、Python `.py`）与 `run_skill_script` 命令路由
//! - 三方库白名单（Deno 依赖、Python 预装库）
//! - 黑名单（Python 禁模块 / 禁 API、技能压缩包跳过条目）
//! - 技能上传扩展名去重合并
//!
//! 凡进入工具 `description`（提示词）的清单，由本模块拼接生成，与运行时判定同源、
//! 避免双源脱节。清单一律保持硬编码常量，不引入配置 / DB 驱动。

pub mod artifact;
pub mod dependency;
pub mod python;
pub mod script;
pub mod skill_import;
pub mod skill_script;

/// 把一组清单项拼成"、"分隔的人读文本（供 description 提示词拼接使用）
pub fn join_list(items: &[&str]) -> String {
    items.join("、")
}