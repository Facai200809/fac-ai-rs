//! 内置工具集
//!
//! 步骤 7~8 的内置工具统一归入此模块：
//! - [`script`]（步骤 7）：`run_script` 脚本执行工具（Deno 沙箱）
//! - [`data`]（步骤 8）：`read_data` / `write_data` 数据读写
//! - [`http`]（步骤 8）：`http_request` 受限 HTTP 调用
//! - [`search`]（步骤 8）：`web_search` / `web_fetch` 检索
//! - [`memory`]（步骤 8）：`memory_read` / `memory_write` 持久记忆
//! - [`control`]（步骤 8）：`finish` / `ask_user` 循环控制

use std::path::Path;

use crate::agent::tool::ToolRegistry;

use std::sync::Arc;

/// 脚本运行时工具（run_script + Deno 沙箱）
pub mod script;

/// 数据读写工具（read_data / write_data）
pub mod data;

/// HTTP 请求工具（http_request）
pub mod http;

/// 检索工具（web_search / web_fetch）
pub mod search;

/// 记忆工具（memory_read / memory_write）
pub mod memory;

/// 控制工具（finish / ask_user）
pub mod control;

/// 注册全部内置工具到 Registry
///
/// 在 agent 启动时调用一次，后续 MCP/A2A 工具在此之后追加注册。
///
/// # 注册清单
/// | 工具 | 模块 | read_only | terminal |
/// |------|------|:-:|:-:|
/// | `run_script` | script | ✗ | |
/// | `read_data` | data | ✓ | |
/// | `write_data` | data | ✗ | |
/// | `http_request` | http | ✗ | |
/// | `web_search` | search | ✓ | |
/// | `web_fetch` | search | ✓ | |
/// | `memory_read` | memory | ✓ | |
/// | `memory_write` | memory | ✗ | |
/// | `finish` | control | ✗ | ✓ |
/// | `ask_user` | control | ✗ | ✓ |
pub fn register_builtin_tools(registry: &mut ToolRegistry, deno_path: &Path) {
    // 脚本运行时（步骤 7）
    registry.register(Arc::new(script::ScriptTool::new(
        deno_path.to_path_buf(),
    )));

    // 数据读写
    registry.register(Arc::new(data::ReadDataTool));
    registry.register(Arc::new(data::WriteDataTool));

    // 网络
    registry.register(Arc::new(http::HttpRequestTool::new()));

    // 检索
    registry.register(Arc::new(search::WebSearchTool::new()));
    registry.register(Arc::new(search::WebFetchTool::new()));

    // 记忆（纯内存模式，步骤 9 集成时注入 DB 连接）
    registry.register(Arc::new(memory::MemoryReadTool::new()));
    registry.register(Arc::new(memory::MemoryWriteTool::new()));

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
