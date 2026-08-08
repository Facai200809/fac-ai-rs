//! Deno 脚本执行器（步骤 7）
//!
//! [`DenoRunner`] 通过 `tokio::process::Command` 启动 Deno 进程执行脚本，
//! 通过 CLI flags 实现 workspace 隔离、权限裁剪和资源限制。
//!
//! # 安全约束（CLI flags 层）
//! - `--allow-read=<workspace>` 文件读仅限 workspace
//! - `--allow-write=<workspace>` 文件写仅限 workspace
//! - `--allow-net` 允许任意网络访问（fetch / 爬虫场景）
//! - `--no-prompt` 禁止交互式权限请求
//! - `--v8-flags=--max-old-space-size=512` 内存上限 512MB
//! - 进程 CWD 设为 workspace：相对路径天然落在 workspace 内，与静态校验器假设一致
//!
//! 安全保障不依赖 `--cached-only`（已移除）：依赖白名单 + 静态校验器两道防线已足够，
//! `--cached-only` 会阻止白名单内的合法依赖下载，导致 `import` 形同虚设。
//!
//! 测试覆盖在 `src/test/unit/script_runtime.rs`。
// selfcheck:ignore-coverage

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::agent::tool::ToolContext;

/// 脚本输出最大长度（截断阈值，10KB）
const MAX_OUTPUT_BYTES: usize = 10_240;

/// Deno 脚本执行器
pub struct DenoRunner {
    /// Deno 二进制路径（new 时已解析为绝对路径或保留原值）
    deno_path: PathBuf,
}

impl DenoRunner {
    /// 创建执行器
    ///
    /// `deno_path` 为 Deno 可执行文件的路径（从 AppConfig 读取）。
    /// 若值为裸名（如 `"deno"`），会自动探测常见安装位置。
    pub fn new(deno_path: PathBuf) -> Self {
        let resolved = resolve_deno_path(&deno_path);
        Self {
            deno_path: resolved,
        }
    }

    /// 执行脚本
    ///
    /// workspace 从 `ctx` 动态获取，确保脚本执行在正确的 conversation 隔离目录内。
    ///
    /// # 执行流程
    /// 1. 写脚本到 workspace 内的临时文件
    /// 2. 用 `tokio::time::timeout` 包裹 Deno 进程（超时从 `ctx` 取）
    /// 3. 收集 stdout / stderr
    /// 4. 清理临时文件
    /// 5. 返回截断后的输出（上限 10KB）
    pub async fn run(&self, code: &str, ctx: &ToolContext) -> anyhow::Result<String> {
        let workspace = &ctx.workspace;

        // 1. 写脚本到 workspace 内的临时文件
        let script_path = workspace.join(format!(".script_turn_{}.ts", ctx.turn));
        tokio::fs::write(&script_path, code).await?;

        // 2. 构造 Deno 命令并执行（带超时）
        // 爬虫场景可能需要抓取多个页面，给足够宽裕的上限；
        // AI 也可分批抓取（每次写部分数据到文件，多次调用）
        let timeout_secs = Duration::from_secs(120); // TODO: 从 SessionConfig::tool_timeout_secs 取
        let result = tokio::time::timeout(
            timeout_secs,
            self.exec_deno(&script_path, workspace),
        )
        .await;

        // 3. 清理临时文件（无论成功失败都清理）
        let _ = tokio::fs::remove_file(&script_path).await;

        match result {
            Ok(Ok(output)) => {
                if output.status.success() {
                    Ok(truncate_output(&String::from_utf8_lossy(&output.stdout)))
                } else {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    anyhow::bail!(
                        "{}\n--- stdout ---\n{}",
                        stderr,
                        truncate_output(&stdout)
                    )
                }
            }
            Ok(Err(e)) => {
                let msg = e.to_string();
                if msg.contains("No such file or directory") {
                    anyhow::bail!(
                        "Deno 未安装或路径不正确（配置路径：{}）。\
                         \n请安装 Deno：curl -fsSL https://deno.land/install.sh | sh\
                         \n或在 config.toml 中设置正确的 deno-path。",
                        self.deno_path.display()
                    )
                } else {
                    anyhow::bail!("Deno 进程启动失败：{e}")
                }
            }
            Err(_) => anyhow::bail!("脚本执行超时（{} 秒）", timeout_secs.as_secs()),
        }
    }

    /// 构造并执行 Deno 命令
    ///
    /// CWD 设为 workspace —— 脚本中的相对路径（如 `Deno.writeTextFile('data.json')`）
    /// 天然解析到 workspace 内，与 `--allow-read/write={workspace}` 和静态校验器的假设完全一致。
    async fn exec_deno(
        &self,
        script_path: &std::path::Path,
        workspace: &std::path::Path,
    ) -> anyhow::Result<std::process::Output> {
        let ws = workspace.display().to_string();

        let output = Command::new(&self.deno_path)
            .args([
                "run",
                // ── 权限裁剪（workspace 隔离）──
                &format!("--allow-read={ws}"),
                &format!("--allow-write={ws}"),
                "--allow-net",  // 网络全开——支持爬虫场景（fetch + DOMParser）
                "--no-prompt",
                // ── 资源限制 ──
                "--v8-flags=--max-old-space-size=512",
                script_path.to_str().unwrap_or(""),
            ])
            .current_dir(workspace)  // CWD 对齐 workspace：相对路径 = workspace 内路径
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await?;

        Ok(output)
    }
}

/// 截断输出到最大长度，超长时附加截断提示
fn truncate_output(s: &str) -> String {
    if s.len() <= MAX_OUTPUT_BYTES {
        return s.to_string();
    }

    let mut end = MAX_OUTPUT_BYTES;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}...（输出已截断，共 {} 字节）",
        &s[..end],
        s.len()
    )
}

/// 解析 Deno 二进制路径。
///
/// 1. 如果配置路径是绝对路径且文件存在，直接返回
/// 2. 如果是裸名（如 `"deno"`），依次探测常见安装位置：
///    - `~/.deno/bin/deno`（deno.land 官方安装脚本默认路径）
///    - `/usr/local/bin/deno`（Homebrew x86 / 手动安装）
///    - `/opt/homebrew/bin/deno`（Homebrew ARM）
/// 3. 找不到则返回原值（让 OS 尝试 PATH 解析，失败时给出友好错误）
fn resolve_deno_path(configured: &PathBuf) -> PathBuf {
    // 绝对路径——直接检查是否存在
    if configured.is_absolute() && configured.exists() {
        return configured.clone();
    }

    // 裸名（如 "deno"）——探测常见安装位置
    if configured.file_name() == Some(std::ffi::OsStr::new("deno"))
        && configured.parent().map_or(true, |p| p.as_os_str().is_empty())
    {
        // 候选路径列表
        let candidates: Vec<PathBuf> = [
            // deno.land 官方安装脚本默认位置
            home_dir().map(|h| h.join(".deno/bin/deno")),
            // Homebrew x86 / 手动安装
            Some(PathBuf::from("/usr/local/bin/deno")),
            // Homebrew ARM (Apple Silicon)
            Some(PathBuf::from("/opt/homebrew/bin/deno")),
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

    // 找不到——返回原值，让 OS 在 exec 时尝试 PATH
    configured.clone()
}

/// 获取用户 home 目录（跨平台）
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}
