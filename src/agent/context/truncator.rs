//! 工具输出截断器——OutputTruncator + TruncatedOutput
//!
//! 单次工具调用输出超过阈值（默认 50KB）时自动截断：完整内容落盘到 session 隔离
//! workspace 的 `.fac/cache/tool-outputs/`，消息内保留首尾各半 + 相对路径占位符，
//! LLM 可通过 Read 工具按需读取。
//!
//! 截断时机：**StepEnd / checkpoint 组装期**（ADR-002 决策 1/4）——工具结果注入
//! 上下文消息之前统一截断，截断产物只存在于内存消息中，持久化仍走 checkpoint 唯一写入口
//! （coding-rule §10.1）。
//!
//! 落盘失败不阻断 loop：warn 日志 + 降级为"完整输出过长已丢弃"占位符（设计要点 5）。

use std::path::{Path, PathBuf};

use crate::shared::models::base;

/// 工具输出截断器（参考 OpenCode `truncation.ts`：50KB 截断 + 占位符）
pub struct OutputTruncator {
    /// 最大输出字节数，默认 51200（50KB），0 表示不截断
    max_bytes: usize,
}

impl OutputTruncator {
    /// 创建截断器（由 `ContextConfig.tool_output_max_bytes` 构造）
    pub fn new(max_bytes: usize) -> Self {
        Self { max_bytes }
    }

    /// 截断工具输出（同步文件 IO；截断不落盘仅当文件写入失败时降级为纯占位符）
    ///
    /// - `tool_name`：工具名（用于生成文件名）
    /// - `output`：工具返回的文本内容（`ToolResult.content`）
    /// - `workspace`：session 隔离 workspace 根目录（已由 `ensure_workspace` 创建）
    ///
    /// 行为：
    /// - `output.len() <= max_bytes` 或 `max_bytes == 0` → 原样返回（`was_truncated = false`）
    /// - 超限 → 保留前 half + 后 half（各 max_bytes/2），完整内容写入
    ///   `{workspace}/.fac/cache/tool-outputs/{tool_name}_{timestamp}.txt`，
    ///   文本注入**相对路径**占位符；文件写入失败 → 用"完整输出过长已丢弃"占位符降级（warn 日志）
    pub fn truncate(&self, tool_name: &str, output: &str, workspace: &Path) -> TruncatedOutput {
        // 1. 未超限 → TruncatedOutput::unchanged(output.to_string())
        if self.max_bytes == 0 || output.len() <= self.max_bytes {
            return TruncatedOutput::unchanged(output.to_string());
        }

        // 2. half = max_bytes / 2；文件名 = format!("{tool_name}_{}.txt", base::now_millis())
        let half = self.max_bytes / 2;
        let cache_dir = workspace.join(".fac/cache/tool-outputs");
        let filename = format!("{tool_name}_{}.txt", base::now_millis());
        let full_path = cache_dir.join(&filename);
        let relative_path = PathBuf::from(".fac/cache/tool-outputs").join(&filename);

        // 3. create_dir_all({workspace}/.fac/cache/tool-outputs/)（懒创建）
        if let Err(e) = std::fs::create_dir_all(&cache_dir) {
            tracing::warn!(path = %cache_dir.display(), error = %e, "工具输出缓存目录创建失败");
            return degraded(output, half);
        }

        // 4. 写完整 output 到文件；失败 → warn! 并返回降级占位符（不向上抛错，截断失败不阻断 loop）
        if let Err(e) = std::fs::write(&full_path, output) {
            tracing::warn!(path = %full_path.display(), error = %e, "工具输出落盘失败，降级为纯占位符");
            return degraded(output, half);
        }

        // 5. 截断文本 = output[..half] + 占位符段 + output[output.len()-half..]
        //    （half 按字节切分，需对齐字符边界，避免 panic 或损坏 UTF-8）
        let head_end = boundary_before(output, half);
        let tail_start = boundary_before(output, output.len() - half);
        let head = &output[..head_end];
        let tail = &output[tail_start..];
        let truncated_bytes = output.len() - head.len() - tail.len();
        let text = format!(
            "{head}\n\n[前半部分...]\n\n... {truncated_bytes} 字节已截断 ...\n\
             完整输出已保存至: {}\n\
             请使用 Read 工具按需读取该文件（支持 offset/limit），不要直接读取全部内容以节省上下文。\n\n\
             [后半部分...]\n\n{tail}",
            relative_path.display(),
        );

        // 6. TruncatedOutput { text, full_output_path, relative_path, was_truncated: true }
        TruncatedOutput {
            text,
            full_output_path: Some(full_path),
            relative_path: Some(relative_path),
            was_truncated: true,
        }
    }
}

/// 构造降级占位符（文件写入失败时使用，不向上抛错）
fn degraded(output: &str, half: usize) -> TruncatedOutput {
    let head_end = boundary_before(output, half);
    let tail_start = boundary_before(output, output.len().saturating_sub(half));
    let head = &output[..head_end];
    let tail = &output[tail_start..];
    let truncated_bytes = output.len() - head.len() - tail.len();
    TruncatedOutput {
        text: format!(
            "{head}\n\n[前半部分...]\n\n... {truncated_bytes} 字节已截断，完整输出过长已丢弃（落盘失败）...\n\n[后半部分...]\n\n{tail}"
        ),
        full_output_path: None,
        relative_path: None,
        was_truncated: true,
    }
}

/// 找到不超过 `idx` 的最大字符边界（避免 UTF-8 切片 panic）
fn boundary_before(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// 截断后的工具输出
pub struct TruncatedOutput {
    /// 注入消息的文本内容（已截断 + 含占位符）
    pub text: String,
    /// 完整输出的 workspace 绝对路径（审计/调试用，不暴露给 LLM）
    pub full_output_path: Option<PathBuf>,
    /// 注入消息中的相对路径（Agent 可用 Read 工具读取），如 `.fac/cache/tool-outputs/search_xxx.txt`
    pub relative_path: Option<PathBuf>,
    /// 是否发生了截断
    pub was_truncated: bool,
}

impl TruncatedOutput {
    /// 构造未截断的实例
    pub fn unchanged(text: String) -> Self {
        Self {
            text,
            full_output_path: None,
            relative_path: None,
            was_truncated: false,
        }
    }
}
