//! 文件读写工具（read_file / write_file / ls_dir）——步骤 8
//!
//! workspace 内的文件读写。`read_file` / `ls_dir` 是只读工具（可并行），
//! `write_file` 是有状态工具（串行）。工具路径自动拼接会话工作目录前缀，
//! 并做路径边界检查，防止 `../` 穿越。
//! `write_file` 仅允许写入 md / json / html / ts / tsx / svg 文件。
//!
//! 路径校验工具已下沉 `shared/schema/artifact.rs`（方案 A，用户已确认）——
//! write_file/read_file/ls_dir 与 gateway media 路由共用同一套越界校验与类型白名单。

use std::path::Path;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::artifact::{
    is_allowed_artifact_extension, resolve_workspace_path,
};
use crate::shared::schema::chat::ToolResult;

use serde_json::json;

/// 文件内容截断阈值（10KB）
const MAX_CONTENT_BYTES: usize = 10_240;

/// 读取 workspace 内的文件（不限文件类型）
///
/// 返回文件内容（大文件自动截断到 10KB）。
/// workspace 从 [`ToolContext`] 动态获取（per-conversation 隔离）。
pub struct ReadFileTool;

#[async_trait::async_trait]
impl Tool for ReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }

    fn description(&self) -> &str {
        "读取 workspace 内的文件（不限文件类型）。\
         大文件（超过 10KB）会自动截断。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "workspace 内的相对路径"
                }
            },
            "required": ["path"]
        })
    }

    fn read_only(&self) -> bool {
        true // 只读，可并行
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let path = match args["path"].as_str() {
            Some(p) => p,
            None => return ToolResult::error(&ctx.session_id, "缺少 path 参数"),
        };

        // 路径自动拼接会话工作目录前缀（相对路径拼 workspace，workspace 内绝对路径直接使用）
        let full = match resolve_workspace_path(&ctx.workspace, path) {
            Some(p) => p,
            None => return ToolResult::error(&ctx.session_id, "路径越界：不允许的路径"),
        };

        match tokio::fs::read_to_string(&full).await {
            Ok(content) => {
                let truncated = super::truncate_text(&content, MAX_CONTENT_BYTES);
                ToolResult::ok(&ctx.session_id, truncated)
            }
            Err(e) => ToolResult::error(
                &ctx.session_id,
                format!("读取失败：{e}"),
            ),
        }
    }
}

// ── 目录树工具 ──

/// 目录树最大递归深度（防止输出爆炸）
const LS_DIR_MAX_DEPTH: usize = 5;

/// 列出工作目录下的目录树
///
/// `path` 不传时返回当前会话工作目录（workspace）的目录树。
/// 目录在前、文件在后，各自按名称排序；递归深度默认 2、最大 5。
pub struct LsDirTool;

#[async_trait::async_trait]
impl Tool for LsDirTool {
    fn name(&self) -> &str {
        "ls_dir"
    }

    fn description(&self) -> &str {
        "列出工作目录下的目录树。path 不传时返回当前工作目录的目录树，\
         可用于查看会话工作区里已有哪些文件。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "相对工作目录的路径（可选，默认当前工作目录）"
                },
                "depth": {
                    "type": "number",
                    "description": "递归深度（可选，默认 2，最大 5）"
                }
            }
        })
    }

    fn read_only(&self) -> bool {
        true // 只读，可并行
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let rel = args["path"].as_str().unwrap_or(".");
        let depth = args["depth"].as_u64().unwrap_or(2).min(LS_DIR_MAX_DEPTH as u64) as usize;

        // 路径自动拼接会话工作目录前缀
        let root = match resolve_workspace_path(&ctx.workspace, rel) {
            Some(p) => p,
            None => return ToolResult::error(&ctx.session_id, "路径越界：不允许的路径"),
        };

        let mut tree = String::new();
        let root_label = if rel == "." { ".\n".to_string() } else { format!("{rel}\n") };
        tree.push_str(&root_label);
        match build_dir_tree(&root, "", depth, &mut tree).await {
            Ok(()) => {
                if tree.trim().is_empty() {
                    tree = "（空目录）".into();
                }
                ToolResult::ok(&ctx.session_id, tree)
            }
            Err(e) => ToolResult::error(
                &ctx.session_id,
                format!("读取目录失败：{e}"),
            ),
        }
    }
}

/// 写入文件到 workspace（仅支持 md / json / html / ts / tsx / svg）
///
/// 将内容写入 workspace 内的指定路径。workspace 从 [`ToolContext`] 动态获取。
/// 完整成功后由 LoopEngine 触发产物三动作（ADR-028 决策 5）——
/// 本工具声明 `produces_artifact() = true` 并写入白名单类型文件。
pub struct WriteFileTool;

#[async_trait::async_trait]
impl Tool for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }

    fn description(&self) -> &str {
        "写入文件到 workspace。仅支持 md / json / html / ts / tsx / svg 文件类型。\
         用于在工具间传递中间结果或保存处理后的数据。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "workspace 内的相对路径"
                },
                "content": {
                    "type": "string",
                    "description": "要写入的内容"
                }
            },
            "required": ["path", "content"]
        })
    }

    fn read_only(&self) -> bool {
        false // 有状态，串行
    }

    /// 产物产出工具标记——完整成功后 LoopEngine 触发三动作（ADR-028 决策 5）
    fn produces_artifact(&self) -> bool {
        true
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let path = match args["path"].as_str() {
            Some(p) => p,
            None => return ToolResult::error(&ctx.session_id, "缺少 path 参数"),
        };
        let content = match args["content"].as_str() {
            Some(c) => c,
            None => return ToolResult::error(&ctx.session_id, "缺少 content 参数"),
        };

        // 路径自动拼接会话工作目录前缀
        let full = match resolve_workspace_path(&ctx.workspace, path) {
            Some(p) => p,
            None => return ToolResult::error(&ctx.session_id, "路径越界：不允许的路径"),
        };

        // 文件类型限制：仅允许 md / json / html / ts / tsx / svg（与 media 读取白名单同一份集合）
        if !is_allowed_artifact_extension(path) {
            return ToolResult::error(
                &ctx.session_id,
                "文件类型不支持：仅允许写入 md / json / html / ts / tsx / svg 文件",
            );
        }

        // 确保父目录存在
        if let Some(parent) = full.parent() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                return ToolResult::error(
                    &ctx.session_id,
                    format!("创建目录失败：{e}"),
                );
            }
        }

        match tokio::fs::write(&full, content).await {
            Ok(()) => ToolResult::ok(
                &ctx.session_id,
                format!("写入成功：{path}（{} 字节）", content.len()),
            ),
            Err(e) => ToolResult::error(
                &ctx.session_id,
                format!("写入失败：{e}"),
            ),
        }
    }
}

/// 精准编辑 workspace 内的已有文件（仅支持 md / json / html / ts / tsx / svg）
///
/// 支持两种**互斥**编辑模式（ADR-034 决策 3）：
/// ① **查找替换**：传 `old` + `new`，`old` 必须命中（否则报错），`replace_all` 控制全替换 / 仅首个；
/// ② **行区间替换**：传 `start_line` + `end_line` + `new`（1-based、含端点），将这几行替换为 `new`（可为多行，空串即删行）。
///
/// 完整成功后由 LoopEngine 触发产物登记——写入已登记路径走 `artifact-updated` 覆盖语义
/// （步骤 2 产物去重），首次写入则走首次登记。声明 `produces_artifact() = true` 复用
/// `write_file` 同套产物链路（ADR-034 决策 4：以 trait 标记而非工具名字符串比较）。
pub struct EditFileTool;

#[async_trait::async_trait]
impl Tool for EditFileTool {
    fn name(&self) -> &str {
        "edit_file"
    }

    fn description(&self) -> &str {
        "修改 workspace 内的已有文件（md / json / html / ts / tsx / svg）。\
         支持两种互斥编辑模式：① 查找替换：传 old+new（old 必须命中，replace_all 控制全替换/仅首个）；\
         ② 行区间替换：传 start_line+end_line+new（1-based 含端点），将这几行替换为 new（可为多行，空串即删行）。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "workspace 内的相对路径"
                },
                "old": {
                    "type": "string",
                    "description": "查找替换模式：要查找的旧文本（必须命中，否则报错）"
                },
                "new": {
                    "type": "string",
                    "description": "替换目标文本（行区间模式可为多行；空串表示删除目标）"
                },
                "start_line": {
                    "type": "integer",
                    "description": "行区间模式：起始行号（1-based，含）"
                },
                "end_line": {
                    "type": "integer",
                    "description": "行区间模式：结束行号（1-based，含）"
                },
                "replace_all": {
                    "type": "boolean",
                    "default": false,
                    "description": "查找替换模式：true 替换全部匹配，false 仅第一处"
                }
            },
            "required": ["path"]
        })
    }

    fn read_only(&self) -> bool {
        false // 有状态，串行
    }

    /// 产物产出工具标记——完整成功后 LoopEngine 触发产物登记（覆盖走 artifact-updated）
    fn produces_artifact(&self) -> bool {
        true
    }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let path = match args["path"].as_str() {
            Some(p) => p,
            None => return ToolResult::error(&ctx.session_id, "缺少 path 参数"),
        };

        // 路径自动拼接会话工作目录前缀 + 白名单校验（与 write_file 共用同一套）
        let full = match resolve_workspace_path(&ctx.workspace, path) {
            Some(p) => p,
            None => return ToolResult::error(&ctx.session_id, "路径越界：不允许的路径"),
        };
        if !is_allowed_artifact_extension(path) {
            return ToolResult::error(
                &ctx.session_id,
                "文件类型不支持：仅允许编辑 md / json / html / ts / tsx / svg 文件",
            );
        }

        // 全量读文件（不存在 / IO 失败 → 报错，不静默新建）
        let content = match tokio::fs::read_to_string(&full).await {
            Ok(c) => c,
            Err(e) => {
                return ToolResult::error(
                    &ctx.session_id,
                    format!("读取失败：文件不存在或不可读（{e}）"),
                )
            }
        };

        // 互斥模式判定与编辑：给定 old → 查找替换；否则 → 行区间替换
        // 两种模式统一返回 Result<String, String>，以便上层一处收口错误
        let old_len = content.len();
        let edited = match args["old"].as_str() {
            Some(old) => match Self::apply_replace(
                content,
                old,
                args["new"].as_str().unwrap_or(""),
                args["replace_all"].as_bool().unwrap_or(false),
            ) {
                Some(v) => Ok(v),
                None => Err("未找到目标文本：old 未在文件中命中".into()),
            },
            None => {
                let start = args["start_line"].as_u64();
                let end = args["end_line"].as_u64();
                match (start, end) {
                    (Some(s), Some(e)) => {
                        Self::apply_line_range(&content, s as usize, e as usize, args["new"].as_str().unwrap_or(""))
                    }
                    _ => Err("缺少编辑目标：需提供 old 进行查找替换，或 start_line+end_line 进行行区间替换".into()),
                }
            }
        };

        let edited = match edited {
            Ok(v) => v,
            Err(msg) => return ToolResult::error(&ctx.session_id, msg),
        };

        // 全量写回
        match tokio::fs::write(&full, &edited).await {
            Ok(()) => ToolResult::ok(
                &ctx.session_id,
                format!("已修改：{path}（{} 字节 → {} 字节）", old_len, edited.len()),
            ),
            Err(e) => ToolResult::error(
                &ctx.session_id,
                format!("写入失败：{e}"),
            ),
        }
    }
}

impl EditFileTool {
    /// 应用查找替换：`old` 必须命中（空串不合法）。
    /// `replace_all = true` 全替换；`false` 仅首个。
    /// 返回 `Some(新内容)`；未命中返回 `None`（调用方报错）。
    pub(crate) fn apply_replace(content: String, old: &str, new: &str, replace_all: bool) -> Option<String> {
        if old.is_empty() || !content.contains(old) {
            return None;
        }
        Some(if replace_all {
            content.replace(old, new)
        } else {
            content.replacen(old, new, 1)
        })
    }

    /// 应用行区间替换：`start_line`/`end_line`（1-based、含端点）。
    /// 将行 `[start_line, end_line]` 替换为 `new`（可为多行，空串即删行）。
    pub(crate) fn apply_line_range(content: &str, start_line: usize, end_line: usize, new: &str) -> Result<String, String> {
        if start_line < 1 {
            return Err(format!("行号越界：start_line={start_line}（行号从 1 开始）"));
        }
        if end_line < start_line {
            return Err(format!("行号越界：start_line={start_line} 大于 end_line={end_line}"));
        }

        // split('\n') 天然保留行边界：结尾换行的空元素作为终止符，join 时还原
        let lines: Vec<&str> = content.split('\n').collect();
        let line_count = if content.ends_with('\n') && lines.len() > 1 {
            lines.len() - 1 // 结尾换行产生的空元素不计入真实行数
        } else {
            lines.len()
        };
        if end_line > line_count {
            return Err(format!(
                "行号越界：文件共 {line_count} 行，无法覆盖 [{start_line}..{end_line}]"
            ));
        }

        // 空串 new = 删除该行区间（不产生任何替换行）；非空时按换行切分成多行
        let mut new_lines: Vec<&str> = if new.is_empty() {
            Vec::new()
        } else {
            new.split('\n').collect()
        };
        let mut out: Vec<&str> = Vec::with_capacity(lines.len() + new_lines.len());
        out.extend_from_slice(&lines[..start_line - 1]);
        out.append(&mut new_lines);
        out.extend_from_slice(&lines[end_line..]);
        Ok(out.join("\n"))
    }
}

// ── 递归生成目录树（ASCII 树形：├── / └── / │）──
///
/// 递归 async fn 经 `BoxFuture` 装箱（避免无限尺寸 future）。
fn build_dir_tree<'a>(
    dir: &'a Path,
    prefix: &'a str,
    depth: usize,
    out: &'a mut String,
) -> futures::future::BoxFuture<'a, std::io::Result<()>> {
    Box::pin(async move {
        if depth == 0 {
            return Ok(());
        }

    // 读取条目并按类型分组：目录在前、文件在后，各自按名称排序
    let mut rd = tokio::fs::read_dir(dir).await?;
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    while let Some(entry) = rd.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        match entry.file_type().await {
            Ok(ft) if ft.is_dir() => dirs.push(name),
            Ok(_) => files.push(name),
            Err(_) => continue, // metadata 失败条目跳过
        }
    }
    dirs.sort();
    files.sort();

    let mut items: Vec<(String, bool)> = Vec::new(); // (名称, 是否目录)
    items.extend(dirs.into_iter().map(|d| (d, true)));
    items.extend(files.into_iter().map(|f| (f, false)));

    let last = items.len().saturating_sub(1);
    for (i, (name, is_dir)) in items.into_iter().enumerate() {
        let is_last = i == last;
        let branch = if is_last { "└── " } else { "├── " };
        let child_prefix = if is_last { "    " } else { "│   " };
        let display = if is_dir { format!("{name}/" ) } else { name.clone() };
        out.push_str(&format!("{prefix}{branch}{display}\n"));

        // 目录递归（子目录读取失败时在树中标记，不中断整体输出）
        if is_dir {
            let child = dir.join(&name);
            let next_prefix = format!("{prefix}{child_prefix}");
            if let Err(e) = build_dir_tree(&child, &next_prefix, depth - 1, out).await {
                out.push_str(&format!("{next_prefix}└── （读取失败：{e}）\n"));
            }
        }
    }
    Ok(())
})
}
