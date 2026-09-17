//! 工具输出截断器——OutputTruncator + TruncatedOutput
//!
//! 单次工具调用输出超过阈值（默认 50KB）时自动截断：完整内容落盘到 session 隔离
//! workspace 的 `.agents/tool-result-cache/`，消息内保留首尾各半 + 相对路径占位符，
//! LLM 可通过 `read_file` 工具按需读取。
//!
//! 截断时机：**StepEnd / checkpoint 组装期**（ADR-002 决策 1/4）——工具结果注入
//! 上下文消息之前统一截断，截断产物只存在于内存消息中，持久化仍走 checkpoint 唯一写入口
//! （coding-rule §10.1）。
//!
//! 落盘失败不阻断 loop：warn 日志 + 降级为"完整输出过长已丢弃"占位符（设计要点 5）。
//!
//! **实现复用**：截断 + 落盘 + 指引的实体逻辑在 `agent/tool/builtin::spill_truncate`，
//! 本组件只负责把它挂到 StepEnd 相位。这样脚本类工具的内层自治落盘（ADR-055）与
//! 本组件的外层兜底共用同一份实现，措辞、落盘路径、截断形态不会分叉。

use std::path::{Path, PathBuf};

use crate::agent::tool::builtin::spill_truncate;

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
    /// 行为（详见 `builtin::spill_truncate`）：
    /// - `output.len() <= max_bytes` 或 `max_bytes == 0` → 原样返回（`was_truncated = false`）
    /// - 超限 → 保留前 half + 后 half（各 max_bytes/2），完整内容写入
    ///   `{workspace}/.agents/tool-result-cache/{tool_name}_{timestamp}.txt`，
    ///   文本注入**相对路径**占位符与 `read_file` 续读指引；
    ///   文件写入失败 → 用"完整输出过长已丢弃"占位符降级（warn 日志）
    pub fn truncate(&self, tool_name: &str, output: &str, workspace: &Path) -> TruncatedOutput {
        let spilled = spill_truncate(tool_name, output, workspace, self.max_bytes);
        TruncatedOutput {
            text: spilled.text,
            full_output_path: spilled.full_path,
            relative_path: spilled.relative_path,
            was_truncated: spilled.was_truncated,
        }
    }
}

/// 截断后的工具输出
pub struct TruncatedOutput {
    /// 注入消息的文本内容（已截断 + 含占位符）
    pub text: String,
    /// 完整输出的 workspace 绝对路径（审计/调试用，不暴露给 LLM）
    pub full_output_path: Option<PathBuf>,
    /// 注入消息中的相对路径（Agent 可用 read_file 读取），如 `.agents/tool-result-cache/search_xxx.txt`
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
