//! 文件读写工具（read_file / write_file / ls_dir）——步骤 8
//!
//! workspace 内的文件读写。`read_file` / `ls_dir` 是只读工具（可并行），
//! `write_file` 是有状态工具（串行）。工具路径自动拼接会话工作目录前缀，
//! 并做路径边界检查，防止 `../` 穿越。
//! `write_file` 仅允许写入 md / json / html / ts / tsx / svg 文件。

use std::path::{Component, Path, PathBuf};

use crate::agent::tool::{Tool, ToolContext};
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
pub struct WriteFileTool;

/// write_file 允许的文件扩展名
const ALLOWED_WRITE_EXTENSIONS: &[&str] = &["md", "json", "html", "ts", "tsx", "svg"];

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

        // 文件类型限制：仅允许 md / json / html / ts / tsx / svg
        if !is_allowed_write_extension(path) {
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

// ── 路径解析与安全检查 ──

/// 解析工具路径——自动拼接会话工作目录前缀
///
/// - 相对路径：校验安全后拼 `workspace` 前缀（如 `data.json` → `{workspace}/data.json`）
/// - 绝对路径：仅允许位于 workspace 前缀内的（如 `{workspace}/sub/file.txt`），其余拒绝
/// - 返回 `None` 表示路径越界
fn resolve_workspace_path(workspace: &Path, path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    if p.is_absolute() {
        if p.starts_with(workspace) {
            Some(p.to_path_buf())
        } else {
            None
        }
    } else if is_safe_relative_path(path) {
        Some(workspace.join(p))
    } else {
        None
    }
}

/// 校验 write_file 的文件扩展名（仅允许 md / json / html / ts / tsx / svg）
fn is_allowed_write_extension(path: &str) -> bool {
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    ALLOWED_WRITE_EXTENSIONS.contains(&ext.as_str())
}

/// 递归生成目录树（ASCII 树形：├── / └── / │）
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

/// 检查相对路径是否安全（不允许 `..` 越过 workspace 根目录）
///
/// 纯词法检查，不依赖文件系统：遍历路径组件，`..` 在根层级即视为越界。
fn is_safe_relative_path(rel: &str) -> bool {
    let path = Path::new(rel);

    // 拒绝绝对路径
    if path.is_absolute() {
        return false;
    }

    // 逐个组件检查：跟踪深度，`..` 在深度 0 时越界
    let mut depth = 0;
    for component in path.components() {
        match component {
            Component::CurDir => {} // "." 忽略
            Component::ParentDir => {
                if depth == 0 {
                    return false; // `..` 在根层级会越界
                }
                depth -= 1;
            }
            Component::Normal(_) => {
                depth += 1;
            }
            Component::RootDir | Component::Prefix(_) => {
                return false; // 绝对路径组件
            }
        }
    }

    true
}
