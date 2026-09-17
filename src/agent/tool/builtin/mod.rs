//! 内置工具集
//!
//! 步骤 7~8 的内置工具统一归入此模块：
//! - [`script`]（步骤 7）：`run_script_by_deno` 脚本执行工具（Deno 沙箱）
//! - [`python`]（ADR-041）：`run_python_script` Python 脚本执行工具（uv venv 沙箱）
//! - [`data`]（步骤 8）：`read_file` / `write_file` 文件读写
//! - [`http`]（步骤 8）：`http_request` 受限 HTTP 调用
//! - [`web`]：`web_structure` 结构提取 + `web_fetch` 正文抓取 + `web_search` 元搜索
//! - [`memory`]（步骤 8）：`memory_read` / `memory_write` 持久记忆
//! - [`control`]（步骤 8）：`finish` / `ask_user` 循环控制

use std::path::Path;

use sea_orm::DatabaseConnection;

use crate::agent::tool::ToolRegistry;

use std::sync::Arc;

/// 脚本运行时工具（run_script_by_deno + Deno 沙箱）
pub mod script;

/// Python 脚本运行时工具（run_python_script + uv venv 沙箱，ADR-041）
pub mod python;

/// 文件读写工具（read_file / write_file）
pub mod data;

/// HTTP 请求工具（http_request）
pub mod http;

/// Web 工具（web_structure / web_fetch）
pub mod web;

/// 记忆工具（memory_read / memory_write）
pub mod memory;

/// 控制工具（finish / ask_user）
pub mod control;

/// 注册全部内置工具到 Registry
///
/// 在 agent 启动时调用一次，后续 MCP/A2A 工具在此之后追加注册。
///
/// `db` 为记忆工具的数据库连接：
/// - `Some`（持久化模式）→ memory_read / memory_write 读写 mem_hot 表
/// - `None`（纯内存模式）→ 降级为空读/跳过（不连 DB）
///
/// `tool_output_max_bytes` 为单次工具输出的全局字节预算（`agent.tool-output-max-bytes`），
/// 作为 `read_file` 的字节安全阀注入——常规体量由行分页控制，该值仅防御单行超长（ADR-054）。
///
/// # 注册清单
/// | 工具 | 模块 | read_only | terminal | 条件 |
/// |------|------|:-:|:-:|------|
/// | `run_script_by_deno` | script | ✗ | | |
/// | `run_python_script` | python | ✗ | | |
/// | `read_file` | data | ✓ | | |
/// | `write_file` | data | ✗ | | |
/// | `edit_file` | data | ✗ | | |
/// | `ls_dir` | data | ✓ | | |
/// | `http_request` | http | ✗ | | |
/// | `web_structure` | web | ✓ | | |
/// | `web_fetch` | web | ✓ | | |
/// | `web_search` | web | ✓ | | |
/// | `memory_read` | memory | ✓ | | |
/// | `memory_write` | memory | ✗ | | |
/// | `finish` | control | ✗ | ✓ | |
/// | `ask_user` | control | ✗ | ✓ | |
pub fn register_builtin_tools(
    registry: &mut ToolRegistry,
    deno_path: &Path,
    python_path: &Path,
    db: Option<DatabaseConnection>,
    searxng_url: Option<String>,
    tool_output_max_bytes: usize,
) {
    // 脚本运行时（步骤 7）
    registry.register(Arc::new(script::ScriptTool::new(
        deno_path.to_path_buf(),
    )));

    // Python 脚本运行时（ADR-041：uv venv 沙箱 + 静态校验 + setrlimit）
    registry.register(Arc::new(python::PythonTool::new(
        python_path.to_path_buf(),
    )));

    // 文件读写 + 目录树
    // read_file 的字节安全阀取全局工具输出预算（ADR-054：不再持有独立的 10KB 上限）
    registry.register(Arc::new(data::ReadFileTool::new(tool_output_max_bytes)));
    registry.register(Arc::new(data::WriteFileTool));
    registry.register(Arc::new(data::EditFileTool));
    registry.register(Arc::new(data::LsDirTool));

    // 网络
    registry.register(Arc::new(http::HttpRequestTool::new()));

    // Web 工具（web_structure + web_fetch + web_search，只读，无条件注册）
    registry.register(Arc::new(web::WebStructureTool::new()));
    registry.register(Arc::new(web::WebFetchTool::new()));
    registry.register(Arc::new(web::WebSearchTool::new(searxng_url)));

    // 记忆（有 DB 连接时读写 mem_hot 表；纯内存模式降级为空读/跳过）
    match db {
        Some(db) => {
            registry.register(Arc::new(memory::MemoryReadTool::with_db(db.clone())));
            registry.register(Arc::new(memory::MemoryWriteTool::with_db(db)));
        }
        None => {
            registry.register(Arc::new(memory::MemoryReadTool::new()));
            registry.register(Arc::new(memory::MemoryWriteTool::new()));
        }
    }

    // 控制
    registry.register(Arc::new(control::FinishTool));
    registry.register(Arc::new(control::AskUserTool));
}

// ── 共享工具函数 ──

/// 截断文本到最大字节长度（在 UTF-8 字符边界处截断）
///
/// 供 data / http / search 等工具复用，避免重复实现。
pub(crate) fn truncate_text(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }

    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}...（已截断，共 {} 字节）",
        &s[..end],
        s.len()
    )
}
