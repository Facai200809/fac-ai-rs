//! Skill 捆绑脚本执行工具（plan 26，ADR-035）
//!
//! [`SkillScriptTool`]：「文件限制更窄、权限给得更宽」的可信脚本执行模型。
//! 本机直跑技能 `scripts/` 目录下的捆绑脚本（Python / Bash / Swift），
//! 复用本机 `uv` / `python3` / `bash` / `swift` 工具链。
//!
//! 三条 MUST（ADR-035）：
//! 1. **结构化接口**：只收 `{skill, script, args[], with?}`，执行走 argv 数组，绝不拼 shell。
//! 2. **文件白名单**：`script` 只接受 `skills/<skill>/scripts/` 一层深内已存在文件。
//! 3. **skills/ 目录只读**：工具自身不写 skill 目录，CWD 与产物落 workspace。
//!
//! 依赖方向：`external/skill → agent::tool`（单向，与 activator 同层），不反向依赖。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::process::Command;

use crate::agent::external::skill::SkillManager;
use crate::agent::tool::{Tool, ToolContext};
use crate::shared::policy::join_list;
use crate::shared::policy::skill_script::{ALLOWED_PROGRAMS, EXTENSION_ROUTE, SCRIPT_LANG_GLOSS};
use crate::shared::schema::chat::ToolResult;

/// 脚本执行超时上限（与 run_script_by_deno 对齐，120 秒）
const SKILL_TIMEOUT: Duration = Duration::from_secs(120);

/// 命令 + 结构化 argv（MUST1：以数组形式传给 Command，绝不拼 shell 字符串）
pub(crate) struct RoutedCommand {
    pub(crate) program: String,
    pub(crate) argv: Vec<String>,
}

/// Skill 捆绑脚本执行工具——`run_skill_script`
#[derive(Debug, Clone)]
pub struct SkillScriptTool {
    /// catalog 技能名快照（构造时取自 SkillManager，用于 schema enum，防幻觉）
    names: Vec<String>,
}

impl SkillScriptTool {
    /// 构造工具；由 SkillManager 在注册时调用（catalog 空时不注册，复用 D7 约定）
    pub fn new(manager: &Arc<SkillManager>) -> Self {
        Self {
            names: manager.names(),
        }
    }

    /// 直接以技能名清单构造（单元测试用，规避跨模块私有字段访问）
    #[cfg(test)]
    pub fn from_names(names: Vec<String>) -> Self {
        Self { names }
    }
}

#[async_trait]
impl Tool for SkillScriptTool {
    fn name(&self) -> &str {
        "run_skill_script"
    }

    fn description(&self) -> &str {
        skill_script_tool_description()
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "skill": {
                    "type": "string",
                    "enum": self.names,
                    "description": "catalog 内技能名（enum 限定，防幻觉）；须与 activate_skill 激活的技能一致"
                },
                "script": {
                    "type": "string",
                    "description": "该技能 scripts/ 下已存在的脚本文件名（不含路径分隔），如 extract_pptx.py"
                },
                "args": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "透传给脚本的字符串位置参数，按序追加，如 [\"input.pptx\", \"--slides\", \"1,3\"]"
                },
                "with": {
                    "type": "string",
                    "description": "（仅 .py）uv 附加依赖包名，如 \"python-pptx\""
                }
            },
            "required": ["skill", "script"]
        })
    }

    fn read_only(&self) -> bool {
        // 可能写 workspace 产物，串行调度
        false
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let skill = match args.get("skill").and_then(|v| v.as_str()) {
            Some(s) => s,
            None => return ToolResult::error(&ctx.session_id, "缺少 skill 参数"),
        };
        let script = match args.get("script").and_then(|v| v.as_str()) {
            Some(s) => s,
            None => return ToolResult::error(&ctx.session_id, "缺少 script 参数"),
        };
        let aargs: Vec<String> = args
            .get("args")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let with = args.get("with").and_then(|v| v.as_str());

        // 白名单1：catalog 内技能 → 真实根目录（兼容嵌套 SKILL.md 历史数据）
        let manager = match &ctx.skills {
            Some(m) => m.clone(),
            None => {
                return ToolResult::error(&ctx.session_id, "run_skill_script 未接线（缺少技能管理器）");
            }
        };
        if manager.get_meta(skill).is_none() {
            return ToolResult::error(&ctx.session_id, format!("未知技能：{skill}"));
        }
        let base_dir = manager.root_dir(skill);

        // 白名单2：scripts/ 一层深文件
        let script_path = match resolve_script(&base_dir, script) {
            Ok(p) => p,
            Err(e) => return ToolResult::error(&ctx.session_id, e),
        };

        // MUST1：命令路由 + argv 数组
        let routed = match command_for(&script_path, &aargs, with) {
            Ok(c) => c,
            Err(e) => return ToolResult::error(&ctx.session_id, e),
        };

        match run_command(&routed, &ctx.workspace).await {
            Ok(text) => ToolResult::ok(&ctx.session_id, text),
            Err(e) => ToolResult::error(&ctx.session_id, format!("脚本执行失败：{e}")),
        }
    }
}

/// 生成 `run_skill_script` 的 description（提示词）。
///
/// 脚本类型与扩展名→执行引擎映射均由 `shared::policy::skill_script` 清单驱动（ADR-043 同源），
/// 改清单即同步影响提示词与运行时 `command_for` 路由。用 `OnceLock` 惰性拼接一次。
fn skill_script_tool_description() -> &'static str {
    static DESC: OnceLock<String> = OnceLock::new();
    DESC.get_or_init(|| {
        // 脚本类型人读标注（Python/Bash/Swift），由 SCRIPT_LANG_GLOSS 驱动
        let langs =
            join_list(&SCRIPT_LANG_GLOSS.iter().map(|(_e, g)| *g).collect::<Vec<_>>());
        // 扩展名 → 执行引擎 映射说明（.py→uv、.sh→bash、.swift→swift），由 EXTENSION_ROUTE 驱动
        let routes = EXTENSION_ROUTE
            .iter()
            .map(|(e, p)| format!(".{e}→{p}"))
            .collect::<Vec<_>>()
            .join("、");
        format!(
            "执行已激活技能自带 scripts/ 目录下的捆绑脚本（{langs}），\
             用于数据提取、格式转换、渲染等本机命令。\
             扩展名决定执行引擎：{routes}。\
             前置条件：先 activate_skill 激活该技能；script 必须是该技能 scripts/ 下已存在的文件名（见激活结果中的资源清单），\
             不要自行新写脚本替代。\
             args 为按序透传的字符串位置参数——注意：多数脚本需要必需的输入参数（如 extract_pptx.py 须传入源 .pptx 文件路径），\
             缺失会报 usage 错误；具体参数看技能参考文档或脚本自带 --help。\
             with 仅对 .py 生效，是经 uv 附加的依赖包名（如 \"python-pptx\"）。\
             脚本在 workspace 目录下运行，输出文件请写到 workspace 内路径（如 ./out/xxx），不要写回技能目录。"
        )
    })
}

/// 解析并校验 skill 脚本路径（MUST2 文件白名单）。
///
/// - `script` 必须是简单文件名：不含 `/`、不含 `..`
/// - 目标 = base_dir/scripts/<script>，必须真实存在此文件
/// - canonicalize 后必须仍位于 scripts/ 一层深内（拒绝软链逃逸 / 子目录 / 越界）
pub(crate) fn resolve_script(base_dir: &Path, script: &str) -> Result<PathBuf, String> {
    let file_name = validate_single_component(script)?;

    let scripts_dir = base_dir.join("scripts");
    let candidate = scripts_dir.join(file_name);
    if !candidate.is_file() {
        return Err(format!(
            "脚本不存在：{file_name}（须位于 {}/scripts/ 下）",
            base_dir.display()
        ));
    }

    let real = candidate
        .canonicalize()
        .map_err(|e| format!("脚本解析失败：{e}"))?;
    let scripts_real = scripts_dir
        .canonicalize()
        .map_err(|e| format!("scripts 目录解析失败：{e}"))?;

    // 双保险：位于 scripts 内且为直接子文件（一层深，拒绝子目录）
    let parent_matches = real.parent() == Some(&scripts_real);
    if real.starts_with(&scripts_real) && parent_matches {
        Ok(real)
    } else {
        Err("脚本路径越界：仅允许 skill/scripts/ 一层深内文件".to_string())
    }
}

/// 校验简单文件名：仅一个顶层组件，非 "." / ".." / 空
fn validate_single_component(name: &str) -> Result<&str, String> {
    let path = Path::new(name);
    let mut comps = path.components();
    if comps.next().is_none() {
        return Err("脚本名为空".to_string());
    }
    if comps.next().is_some() {
        return Err(format!("脚本名含路径分隔，仅允许文件名：{name}"));
    }
    let file = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if file.is_empty() || file == "." || file == ".." {
        return Err(format!("非法脚本名：{name}"));
    }
    Ok(file)
}

/// 按扩展名路由脚本到白名单命令，构造结构化 argv（MUST1）。
///
/// 扩展名 → 命令 映射取自 [`EXTENSION_ROUTE`]（policy 单一来源，ADR-043）：
/// - `.py`   → `uv run [--with <with>] <script> <args...>`
/// - `.sh`   → `bash <script> <args...>`
/// - `.swift`→ `swift <script> <args...>`
/// - 其它    → Err
pub(crate) fn command_for(
    script_path: &Path,
    args: &[String],
    with: Option<&str>,
) -> Result<RoutedCommand, String> {
    let ext = script_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let script_arg = script_path.to_string_lossy().into_owned();

    // 查表路由（policy::skill_script::EXTENSION_ROUTE），未注册扩展名一律拒绝
    let program = EXTENSION_ROUTE
        .iter()
        .find(|(e, _p)| *e == ext)
        .map(|(_e, p)| *p)
        .ok_or_else(|| {
            let allowed = EXTENSION_ROUTE
                .iter()
                .map(|(e, _p)| format!(".{e}"))
                .collect::<Vec<_>>()
                .join("/");
            format!("不支持的脚本类型：.{ext}（允许 {allowed}）")
        })?;

    let mut argv = Vec::new();
    if ext == "py" {
        // 以 uv run 承载，保留 with 附加依赖参数
        argv.push("run".to_string());
        if let Some(w) = with {
            // with 仅允许单个 uv 包名（字母/数字/'-'/'_'/'.'），拒绝空白与 shell 元字符，防注入
            if !w
                .chars()
                .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.')
            {
                return Err("with 参数含非法字符（仅允许单个包名）".to_string());
            }
            argv.push("--with".to_string());
            argv.push(w.to_string());
        }
    }
    argv.push(script_arg);

    debug_assert!(ALLOWED_PROGRAMS.contains(&program), "命令路由必须落在白名单内");

    // 透传参数全部作为位置参数追加（从不出现在 shell 拼接中）
    for a in args {
        argv.push(a.clone());
    }
    Ok(RoutedCommand {
        program: program.to_string(),
        argv,
    })
}

/// 执行路由好的命令，返回截断后的合并输出（失败含 stderr）。
///
/// - CWD = workspace（产物落 workspace，符合 MUST3）
/// - CWD 不设在 skill 目录 → 工具自身不写 skill 目录
/// - 超时 SKILL_TIMEOUT
pub(crate) async fn run_command(
    routed: &RoutedCommand,
    workspace: &Path,
) -> anyhow::Result<String> {
    let mut cmd = Command::new(&routed.program);
    cmd.args(&routed.argv) // 关键：argv 数组，绝不 .shell()
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("无法启动 {}：{e}", routed.program))?;

    let output = tokio::time::timeout(SKILL_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| anyhow::anyhow!("脚本执行超时（{} 秒）", SKILL_TIMEOUT.as_secs()))??;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    if output.status.success() {
        Ok(truncate(&stdout, workspace))
    } else {
        anyhow::bail!(
            "{}",
            truncate(&format!("{}\n--- stderr ---\n{}", stdout, stderr), workspace)
        )
    }
}

/// 脚本输出的超限处置：全量落盘 + 首尾各半 + `read_file` 续读指引（ADR-055）
///
/// 复用 `tool::builtin` 的公共实现，与其它脚本类工具保持同一阈值、同一落盘目录、
/// 同一指引措辞。
fn truncate(s: &str, workspace: &Path) -> String {
    crate::agent::tool::builtin::spill_truncate(
        "run_skill_script",
        s,
        workspace,
        crate::agent::tool::builtin::TOOL_OUTPUT_SPILL_BYTES,
    )
    .text
}