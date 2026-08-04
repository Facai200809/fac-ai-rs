//! Deno 脚本执行器（步骤 7）
//!
//! [`DenoRunner`] 通过 `tokio::process::Command` 启动 Deno 进程执行脚本，
//! 通过 CLI flags 实现 workspace 隔离、权限裁剪和资源限制。
//!
//! # 安全约束（CLI flags 层）
//! - `--allow-read=<workspace>` 文件读仅限 workspace
//! - `--allow-write=<workspace>` 文件写仅限 workspace
//! - `--allow-net=<allowlist>` 网络仅限白名单域名
//! - `--no-prompt` 禁止交互式权限请求
//! - `--cached-only` 禁止运行时下载依赖
//! - `--v8-flags=--max-old-space-size=512` 内存上限 512MB
//!
//! 测试覆盖在 `src/test/unit/script_runtime.rs`。
// selfcheck:ignore-coverage

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::agent::tool::ToolContext;

/// Deno 网络白名单（硬编码常用域名，后续迁移到配置）
const NET_ALLOWLIST: &str = "api.example.com,registry.npmjs.org";

/// 脚本输出最大长度（截断阈值，10KB）
const MAX_OUTPUT_BYTES: usize = 10_240;

/// Deno 脚本执行器
pub struct DenoRunner {
    /// Deno 二进制路径
    deno_path: PathBuf,
}

impl DenoRunner {
    /// 创建执行器
    ///
    /// `deno_path` 为 Deno 可执行文件的路径（从 AppConfig 读取）。
    pub fn new(deno_path: PathBuf) -> Self {
        Self { deno_path }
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
        let timeout_secs = Duration::from_secs(30); // TODO: 从 SessionConfig::tool_timeout_secs 取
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
            Ok(Err(e)) => anyhow::bail!("Deno 进程启动失败：{e}"),
            Err(_) => anyhow::bail!("脚本执行超时（{} 秒）", timeout_secs.as_secs()),
        }
    }

    /// 构造并执行 Deno 命令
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
                &format!("--allow-net={NET_ALLOWLIST}"),
                "--no-prompt",
                "--cached-only",
                // ── 资源限制 ──
                "--v8-flags=--max-old-space-size=512",
                script_path.to_str().unwrap_or(""),
            ])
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
