//! 脚本运行时工具（run_script_by_deno + Deno 沙箱 + 安全校验）——步骤 7
//!
//! 模块组织：
//! - [`ScriptTool`]：Tool trait 实现，agent 通过 `run_script_by_deno` 调用
//! - [`super::runner::DenoRunner`]：实际执行 Deno 进程
//! - [`super::validator::ScriptValidator`]：静态安全校验
//! - [`DependencyAllowlist`]：依赖白名单（自 ADR-043 迁入 `shared/policy/dependency` 并重导出）
//!
//! # 安全模型（两道防线 + 运行时硬限制）
//! 1. **依赖白名单**：静态校验阶段扫描 import，未授权的依赖直接拒绝
//! 2. **禁止 API 扫描**：进程创建/端口监听/eval/动态 import/环境变量读取
//! 3. **Deno CLI flags**：workspace 隔离、权限裁剪、内存上限、超时
//!
//! 沙箱是 `run_script_by_deno` 的固有属性，不可选、不可绕过。

mod runner;
mod validator;

pub use crate::shared::policy::dependency::DependencyAllowlist;
pub use runner::DenoRunner;
pub use validator::ScriptValidator;

use std::path::PathBuf;
use std::sync::OnceLock;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::policy::dependency::DENO_ALLOWLIST_TABLE;
use crate::shared::schema::chat::ToolResult;

/// 脚本执行工具——agent 的核心通用能力
///
/// LLM 调用 `run_script_by_deno` 时提供 `file_path`（workspace 内已存在的 `.ts` / `.tsx` / `.js`
/// 脚本），脚本执行必然走 Deno 沙箱。脚本须先经 `write_file` 落盘，失败可用
/// `edit_file` 定点修补后重跑，无需整段重新生成。
/// 不存在"不开沙箱直接跑"的选项——这是工具内部硬编码行为。
///
/// workspace 从 [`ToolContext`] 动态获取（per-conversation 隔离），不在构造时固定。
pub struct ScriptTool {
    /// Deno 脚本执行器
    runner: DenoRunner,
    /// 静态安全校验器
    validator: ScriptValidator,
}

impl ScriptTool {
    /// 创建脚本工具
    ///
    /// `deno_path` 为 Deno 可执行文件路径（从 AppConfig 读取）。
    pub fn new(deno_path: PathBuf) -> Self {
        Self {
            runner: DenoRunner::new(deno_path),
            validator: ScriptValidator::new(),
        }
    }
}

#[async_trait::async_trait]
impl Tool for ScriptTool {
    fn name(&self) -> &str {
        "run_script_by_deno"
    }

    fn description(&self) -> &str {
        static DESC: OnceLock<String> = OnceLock::new();
        DESC.get_or_init(|| {
            let libs = DENO_ALLOWLIST_TABLE
                .iter()
                .map(|(name, gloss)| {
                    if gloss.is_empty() {
                        name.to_string()
                    } else {
                        format!("{name}（{gloss}）")
                    }
                })
                .collect::<Vec<_>>()
                .join("、");
            format!(
                "在 Deno 沙箱中执行 TypeScript/JavaScript 脚本处理数据。\
                 注意：本工具是 Deno 环境（不是 Node）——没有 require，导入模块一律用 import 语句。\
                 导入 npm 包用 npm: 前缀：import X from \"npm:包名\"。\
                 前置：脚本须先经 write_file 落盘为 workspace 内的 .ts/.tsx 文件，此工具只接收 file_path（相对 workspace）。\
                 失败后请用 edit_file 定点修补脚本再重跑，不要整段重新生成。\
                 示例（脚本 scripts/parse.ts 中）：import PptxGenJS from \"npm:pptxgenjs\"; const p = new PptxGenJS(); ... await p.writeFile({{ fileName: \"out.pptx\" }});\
                 可直接使用：jsr:@std/*（标准库）、{libs}、node:fs 等 Node 内置模块。\
                 也允许 import ./本地文件（workspace 内相互引用，如 import X from \"./slides/slide-01.ts\"），无需把代码合并成单文件。\
                 内置 fetch 与 DOMParser 可编写网页爬虫。文件读写限 workspace 目录（相对路径 = workspace 内）。\
                 禁止：动态 import()、创建子进程（Deno.Command）、监听端口（Deno.listen）、读取环境变量（Deno.env）。"
            )
        })
    }

    fn schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "file_path": {
                    "type": "string",
                    "description": "workspace 内已存在的 .ts/.tsx 脚本文件相对路径"
                }
            },
            "required": ["file_path"]
        })
    }

    fn read_only(&self) -> bool {
        false // 有状态，串行调度
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let file_path = args["file_path"].as_str().unwrap_or("");

        if file_path.is_empty() {
            return ToolResult::error(
                &ctx.session_id,
                "缺少 file_path 参数，请提供 workspace 内已存在的 .ts/.tsx/.js 脚本文件路径",
            );
        }

        // 防线 1：file_path 校验（workspace 内 + .ts/.tsx/.js 扩展名），读取前执行
        let full = match self.validator.resolve_script_path(file_path, &ctx.workspace) {
            Ok(p) => p,
            Err(msg) => return ToolResult::error(&ctx.session_id, msg),
        };

        // 读取脚本内容（已限定 workspace 内）
        let code = match tokio::fs::read_to_string(&full).await {
            Ok(c) => c,
            Err(e) => {
                return ToolResult::error(
                    &ctx.session_id,
                    format!("读取脚本失败 {}：{e}", full.display()),
                )
            }
        };

        // 防线 2：代码内容静态安全校验（读取文件后执行）
        if let Err(violations) = self.validator.validate(&code, &ctx.workspace) {
            return ToolResult::error(
                &ctx.session_id,
                format!("脚本安全校验未通过：\n{}", violations.join("\n")),
            );
        }

        // 执行脚本文件（workspace 从 ctx 动态获取）
        match self.runner.run(&full, ctx).await {
            Ok(output) => ToolResult::ok(&ctx.session_id, output),
            Err(e) => ToolResult::error(&ctx.session_id, format!("脚本执行失败：{e}")),
        }
    }
}
