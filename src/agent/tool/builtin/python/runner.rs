//! Python 脚本执行器（ADR-041）
//!
//! [`PythonRunner`] 通过 `tokio::process::Command` 启动配置的 venv 中的 python
//! 子进程执行 `.py` 脚本。
//!
//! # 安全约束
//! Python 无 Deno 式 CLI 权限 flags（`--allow-read/write/net`），安全由三层承担：
//! 1. **venv 预装白名单库**（ADR-041 决策 3）：未授权库 `import` 因缺包而失败
//! 2. **前置静态校验**（[`PythonValidator`](super::validator::PythonValidator)）
//! 3. **进程内资源限制**（ADR-041 决策 5）：通过 `-c` 注入一次性引导码调用
//!    `resource.setrlimit` 设置 RLIMIT_AS / RLIMIT_CPU / RLIMIT_NOFILE，再
//!    `os.execv` 移交控制权给目标脚本。
//!
//! 网络全开（ADR-041 决策 6），对齐 Deno `--allow-net` 现状，支持爬虫等联网场景。
//! 不给 pip 安装权限：venv 只装白名单库 + 静态禁 import 子进程/危险模块。
//!
//! 测试覆盖在 `src/test/unit/python_tool.rs`（仅静态校验逻辑；runner 依赖真实
//! python 环境，运行时手动验证）。
// selfcheck:ignore-coverage

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::agent::tool::builtin::{spill_truncate, TOOL_OUTPUT_SPILL_BYTES};
use crate::agent::tool::ToolContext;

/// 一次性引导码：在目标脚本内设置资源限制后 exec 移交控制权
///
/// 说明：
/// - 先设三项 rlimit（虚拟内存 / CPU 秒数 / 最大文件数），exec 后仍生效。
/// - `-c` 模式下 `sys.argv[0]` 为 `-c`，`sys.argv[1:]` 为脚本路径；
///   `os.execv(sys.executable, [python] + sys.argv[1:])` 等价于 `python <script>`，
///   保留 rlimit 同时替换当前进程。
/// - 引导码只 import `resource / os / sys`，不含 pip，保证进程内不可调包管理器。
///
/// 健壮性（修复 "current limit exceeds maximum limit"）：
/// - 非特权进程无法把某资源限额**增大**到当前 hard limit 之上。硬编码目标值
///   （如 CPU=120）一旦超过进程当前 hard limit 即抛 ValueError。故设置前先
///   `getrlimit` 读取当前 hard limit，取 `min(目标值, 当前 hard)`；
///   当前 hard 为 RLIM_INFINITY（无上限）时直接用目标值。
/// - 逐个 setrlimit 用 try/except 容错：机器/父进程已设更严限制时保持其值并跳过，
///   资源限制是纵深防御层，不应成为阻断脚本执行的故障点（绝不放宽、绝不阻断）。
const RLIMIT_BOOTSTRAP: &str = r#"
import os, resource, sys

_INF = resource.RLIM_INFINITY

def _set_limit(res, want_soft, want_hard):
    """尽力设置资源限额，不阻断启动。"""
    try:
        cur_soft, cur_hard = resource.getrlimit(res)
    except (ValueError, OSError):
        return
    # hard 取 min(目标, 当前)；当前无上限则用目标值
    hard = want_hard if cur_hard == _INF else min(want_hard, cur_hard)
    soft = min(want_soft, hard)
    try:
        resource.setrlimit(res, (soft, hard))
    except (ValueError, OSError):
        pass

_set_limit(resource.RLIMIT_AS, 512 * 1024 * 1024, 512 * 1024 * 1024)
_set_limit(resource.RLIMIT_CPU, 120, 120)
_set_limit(resource.RLIMIT_NOFILE, 256, 256)

os.execv(sys.executable, [sys.executable] + sys.argv[1:])
"#;

/// Python 脚本执行器
pub struct PythonRunner {
    /// Python 可执行路径（new 时已按 resolve_python_path 解析）
    python_path: PathBuf,
}

impl PythonRunner {
    /// 创建执行器
    ///
    /// `python_path` 为 Python 可执行文件路径（建议指向 uv 预装白名单库的 venv 的
    /// `bin/python`，从 AppConfig 的 `python-path` 读取）。裸名（如 `"python"`）
    /// 会自动探测常见安装位置。
    pub fn new(python_path: PathBuf) -> Self {
        let resolved = resolve_python_path(&python_path);
        Self {
            python_path: resolved,
        }
    }

    /// 执行脚本文件
    ///
    /// 脚本文件须已存在于 workspace 内（`script_path` 由调用方经
    /// [`PythonValidator::resolve_script_path`](super::validator::PythonValidator) 校验后
    /// 传入的绝对路径）。
    ///
    /// # 执行流程
    /// 1. 用 `tokio::time::timeout` 包裹 python 进程
    /// 2. 收集 stdout / stderr
    /// 3. 返回处置后的输出：超 [`TOOL_OUTPUT_SPILL_BYTES`] 时全量落盘
    ///    `.agents/tool-result-cache/` 并附 `read_file` 续读指引（ADR-055）
    pub async fn run(&self, script_path: &Path, ctx: &ToolContext) -> anyhow::Result<String> {
        let workspace = &ctx.workspace;

        let timeout_secs = Duration::from_secs(120); // TODO: 从 SessionConfig::tool_timeout_secs 取
        let result = tokio::time::timeout(
            timeout_secs,
            self.exec_python(script_path, workspace),
        )
        .await;

        match result {
            Ok(Ok(output)) => {
                if output.status.success() {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    Ok(python_spill(&stdout, workspace))
                } else {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    anyhow::bail!(
                        "{}\n--- stdout ---\n{}",
                        stderr,
                        python_spill(&stdout, workspace)
                    )
                }
            }
            Ok(Err(e)) => {
                let msg = e.to_string();
                if msg.contains("No such file or directory") {
                    anyhow::bail!(
                        "Python 未安装或路径不正确（配置路径：{}）。\
                         \n请安装 Python 3：建议使用 uv 创建预装白名单库的 venv，\
                         并在 config.toml 中设置 python-path 指向其 bin/python。",
                        self.python_path.display()
                    )
                } else {
                    anyhow::bail!("Python 进程启动失败：{e}")
                }
            }
            Err(_) => anyhow::bail!("脚本执行超时（{} 秒）", timeout_secs.as_secs()),
        }
    }

    /// 构造并执行 Python 命令
    ///
    /// CWD 设为 workspace —— 脚本中的相对路径天然解析到 workspace 内。
    /// 复用别名：脚本路径经 `-c <引导码>` 注入 rlimit 后 exec；引导码持 `resource/os/sys`，
    /// 不含 pip，进程内不可调包管理器。
    async fn exec_python(
        &self,
        script_path: &Path,
        workspace: &Path,
    ) -> anyhow::Result<std::process::Output> {
        let output = Command::new(&self.python_path)
            .arg("-c")
            .arg(RLIMIT_BOOTSTRAP)
            .arg(script_path)  // 作为 sys.argv[1:]，引导码 exec 后交付给脚本
            .current_dir(workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await?;

        Ok(output)
    }
}

/// 脚本输出的超限处置：全量落盘 + 首尾各半 + `read_file` 续读指引（ADR-055）
fn python_spill(s: &str, workspace: &Path) -> String {
    spill_truncate("run_python_script", s, workspace, TOOL_OUTPUT_SPILL_BYTES).text
}

/// 解析 Python 可执行路径（对齐 [`super::script::runner::resolve_deno_path`]）
///
/// 1. 绝对路径且存在 → 直接用
/// 2. 裸名（如 `"python"`）→ 探测常见 venv/系统位置：
///    - `~/.local/bin/python`（uv 默认 user 安装）
///    - `/usr/local/bin/python3`（Homebrew x86）
///    - `/opt/homebrew/bin/python3`（Homebrew ARM）
///    - `~/.pyenv/shims/python`（pyenv）
/// 3. 找不到 → 返回原值（让 OS PATH 解析，失败时给出友好错误）
fn resolve_python_path(configured: &PathBuf) -> PathBuf {
    if configured.is_absolute() && configured.exists() {
        return configured.clone();
    }

    // 仅对裸名（无父目录的简单文件名）做常见位置探测
    if let Some(file_name) = configured.file_name() {
        if configured.parent().map_or(true, |p| p.as_os_str().is_empty()) {
            let base = file_name.to_string_lossy().to_string();
            let candidates: Vec<PathBuf> = [
                home_dir().map(|h| h.join(format!(".local/bin/{base}"))),   // uv user 安装
                Some(PathBuf::from(&format!("/usr/local/bin/{base}"))),
                Some(PathBuf::from(&format!("/opt/homebrew/bin/{base}"))),
                home_dir()
                    .map(|h| h.join(format!(".pyenv/shims/{base}"))),
            ]
            .into_iter()
            .flatten()
            .collect();

            for candidate in &candidates {
                if candidate.exists() {
                    return candidate.clone();
                }
            }
        }
    }

    configured.clone()
}

/// 获取用户 home 目录（跨平台）
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}