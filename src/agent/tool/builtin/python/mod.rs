//! Python 脚本运行时工具（run_python_script + uv venv 沙箱 + 静态校验 + setrlimit）——ADR-041
//!
//! 模块组织：
//! - [`PythonTool`]：Tool trait 实现，agent 通过 `run_python_script` 调用
//! - [`super::runner::PythonRunner`]：实际执行 venv 中的 python 进程
//! - [`super::validator::PythonValidator`]：静态安全校验
//! - [`PythonScriptPolicy`]：禁止项策略（黑名单，自 ADR-043 迁入 `shared/policy/python` 并重导出）
//!
//! # 安全模型（三层防线，ADR-041 决策 2/4/5）
//! 1. **venv 预装白名单库**：未授权第三方库 import 因缺包而天然失败
//! 2. **静态校验**：正则快检，禁止危险模块/API/越权路径
//! 3. **进程内资源限制**：引导码注入 `resource.setrlimit`（内存/CPU/文件数）+ 超时
//!
//! 沙箱是 `run_python_script` 的固有属性，不可选、不可绕过。
//! 网络全开（ADR-041 决策 6），对齐 Deno `--allow-net`。

mod runner;
mod validator;

pub use crate::shared::policy::python::PythonScriptPolicy;
pub use runner::PythonRunner;
pub use validator::PythonValidator;

use std::path::PathBuf;
use std::sync::OnceLock;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::policy::python::PY_PREINSTALL_TABLE;
use crate::shared::schema::chat::ToolResult;

/// Python 脚本执行工具——agent 的通用 Python 数据处理能力（ADR-041）
///
/// LLM 调用 `run_python_script` 时提供 `file_path`（workspace 内已存在的 `.py` 脚本），
/// 脚本在 uv 预装白名单库的 venv 隔离环境中执行。脚本须先经 `write_file` 落盘，
/// 失败可用 `edit_file` 定点修补后重跑。
///
/// workspace 从 [`ToolContext`] 动态获取（per-conversation 隔离），不在构造时固定。
pub struct PythonTool {
    /// venv python 脚本执行器
    runner: PythonRunner,
    /// 静态安全校验器
    validator: PythonValidator,
}

impl PythonTool {
    /// 创建 Python 脚本工具
    ///
    /// `python_path` 为 Python 可执行路径（从 AppConfig 的 `python-path` 读取，
    /// 建议指向 uv 预装白名单库的 venv 的 bin/python）。
    pub fn new(python_path: PathBuf) -> Self {
        Self {
            runner: PythonRunner::new(python_path),
            validator: PythonValidator::new(),
        }
    }
}

#[async_trait::async_trait]
impl Tool for PythonTool {
    fn name(&self) -> &str {
        "run_python_script"
    }

    fn description(&self) -> &str {
        static DESC: OnceLock<String> = OnceLock::new();
        DESC.get_or_init(|| {
            let pkgs = PY_PREINSTALL_TABLE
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
            let forbidden = PythonScriptPolicy::new().forbidden_imports.join("、");
            format!(
                "在 Python 虚拟环境（预装 {pkgs}）中执行脚本处理数据。\
                 注意：本工具是 Python 环境（不是 Deno、不是 Node）。\
                 前置：脚本须先经 write_file 落盘为 workspace 内的 .py 文件，此工具只接收 file_path（相对 workspace）。\
                 失败后请用 edit_file 定点修补脚本再重跑，不要整段重新生成。\
                 可直接 import：{pkgs} 及 Python 标准库。\
                 文件读写限 workspace 目录（相对路径 = workspace 内）。\
                 网络访问默认可用（同 Deno，requests 可直接用）。\
                 禁止：import {forbidden} 等危险模块；os.system、eval、exec、__import__ 等动态执行能力。"
            )
        })
    }

    fn schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "file_path": {
                    "type": "string",
                    "description": "workspace 内已存在的 .py 脚本文件相对路径"
                }
            },
            "required": ["file_path"]
        })
    }

    fn read_only(&self) -> bool {
        false // 脚本可能写文件、改状态，串行调度
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let file_path = args["file_path"].as_str().unwrap_or("");

        if file_path.is_empty() {
            return ToolResult::error(
                &ctx.session_id,
                "缺少 file_path 参数，请提供 workspace 内已存在的 .py 脚本文件路径",
            );
        }

        // 防线 1：file_path 校验（workspace 内 + .py 扩展名），读取前执行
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

        // 防线 3：执行脚本（venv python，CWD 锁 workspace，引导码注入 setrlimit）
        match self.runner.run(&full, ctx).await {
            Ok(output) => ToolResult::ok(&ctx.session_id, output),
            Err(e) => ToolResult::error(&ctx.session_id, format!("脚本执行失败：{e}")),
        }
    }
}