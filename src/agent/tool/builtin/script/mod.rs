//! 脚本运行时工具（run_script + Deno 沙箱 + 安全校验）——步骤 7
//!
//! 模块组织：
//! - [`ScriptTool`]：Tool trait 实现，agent 通过 `run_script` 调用
//! - [`super::runner::DenoRunner`]：实际执行 Deno 进程
//! - [`super::validator::ScriptValidator`]：静态安全校验
//! - [`super::allowlist::DependencyAllowlist`]：依赖白名单
//!
//! # 安全模型（两道防线 + 运行时硬限制）
//! 1. **依赖白名单**：静态校验阶段扫描 import，未授权的依赖直接拒绝
//! 2. **禁止 API 扫描**：进程创建/端口监听/eval/动态 import/环境变量读取
//! 3. **Deno CLI flags**：workspace 隔离、权限裁剪、内存上限、超时
//!
//! 沙箱是 `run_script` 的固有属性，不可选、不可绕过。

mod allowlist;
mod runner;
mod validator;

pub use allowlist::DependencyAllowlist;
pub use runner::DenoRunner;
pub use validator::ScriptValidator;

use std::path::PathBuf;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

/// 脚本执行工具——agent 的核心通用能力
///
/// LLM 调用 `run_script` 时只提供 `code` 参数，脚本执行必然走 Deno 沙箱。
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
        "run_script"
    }

    fn description(&self) -> &str {
        "在 Deno 沙箱中执行 TypeScript/JavaScript 脚本处理数据。\
         注意：本工具是 Deno 环境（不是 Node）——没有 require，导入模块一律用 import 语句。\
         导入 npm 包用 npm: 前缀：import X from \"npm:包名\"。\
         示例（生成 PPTX）：import PptxGenJS from \"npm:pptxgenjs\"; const p = new PptxGenJS(); ... await p.writeFile({ fileName: \"out.pptx\" });\
         可直接使用：jsr:@std/*（标准库）、npm:pptxgenjs（PPTX 生成）、npm:csv-parse、npm:csv-stringify、npm:date-fns、npm:node-forge、npm:linkedom、npm:cheerio、node:fs 等 Node 内置模块。\
         内置 fetch 与 DOMParser 可编写网页爬虫。文件读写限 workspace 目录（相对路径 = workspace 内）。\
         禁止：动态 import()、创建子进程（Deno.Command）、监听端口（Deno.listen）、读取环境变量（Deno.env）。"
    }

    fn schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "code": {
                    "type": "string",
                    "description": "TypeScript 脚本源码"
                }
            },
            "required": ["code"]
        })
    }

    fn read_only(&self) -> bool {
        false // 有状态，串行调度
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let code = args["code"].as_str().unwrap_or("");

        if code.is_empty() {
            return ToolResult::error(
                &ctx.session_id,
                "脚本代码为空，请提供 code 参数",
            );
        }

        // 防线 2：静态安全校验（workspace 从 ctx 动态获取）
        if let Err(violations) = self.validator.validate(code, &ctx.workspace) {
            return ToolResult::error(
                &ctx.session_id,
                format!("脚本安全校验未通过：\n{}", violations.join("\n")),
            );
        }

        // 执行脚本（workspace 从 ctx 动态获取）
        match self.runner.run(code, ctx).await {
            Ok(output) => ToolResult::ok(&ctx.session_id, output),
            Err(e) => ToolResult::error(&ctx.session_id, format!("脚本执行失败：{e}")),
        }
    }
}
