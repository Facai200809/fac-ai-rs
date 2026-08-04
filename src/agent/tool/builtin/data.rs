//! 数据读写工具（read_data / write_data）——步骤 8
//!
//! workspace 内的 key-value + 文件读写。`read_data` 是只读工具（可并行），
//! `write_data` 是有状态工具（串行）。两者都做路径边界检查，防止 `../` 穿越。

use std::path::{Component, Path};

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

use serde_json::json;

/// 文件内容截断阈值（10KB）
const MAX_CONTENT_BYTES: usize = 10_240;

/// 读取 workspace 内的数据文件
///
/// 支持 JSON/CSV/文本格式，返回文件内容（大文件自动截断到 10KB）。
/// workspace 从 [`ToolContext`] 动态获取（per-conversation 隔离）。
pub struct ReadDataTool;

#[async_trait::async_trait]
impl Tool for ReadDataTool {
    fn name(&self) -> &str {
        "read_data"
    }

    fn description(&self) -> &str {
        "读取 workspace 内的数据文件。支持 JSON/CSV/文本格式。\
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

        // 路径边界检查
        if !is_safe_relative_path(path) {
            return ToolResult::error(&ctx.session_id, "路径越界：不允许的相对路径");
        }

        let full = ctx.workspace.join(path);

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

/// 写入数据到 workspace
///
/// 将内容写入 workspace 内的指定路径。workspace 从 [`ToolContext`] 动态获取。
pub struct WriteDataTool;

#[async_trait::async_trait]
impl Tool for WriteDataTool {
    fn name(&self) -> &str {
        "write_data"
    }

    fn description(&self) -> &str {
        "写入数据到 workspace 内的文件。\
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

        // 路径边界检查
        if !is_safe_relative_path(path) {
            return ToolResult::error(&ctx.session_id, "路径越界：不允许的相对路径");
        }

        let full = ctx.workspace.join(path);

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

// ── 路径安全检查 ──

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
