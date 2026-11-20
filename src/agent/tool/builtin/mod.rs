//! 内置工具集
//!
//! 步骤 7~8 的内置工具统一归入此模块：
//! - [`script`]（步骤 7）：`run_script_by_deno` 脚本执行工具（Deno 沙箱）
//! - [`python`]（ADR-041）：`run_python_script` Python 脚本执行工具（uv venv 沙箱）
//! - [`data`]（步骤 8）：`read_file` / `write_file` / `edit_file` / `ls_dir` / `delete_file` 文件读写与删除
//! - [`http`]（步骤 8）：`http_request` 受限 HTTP 调用
//! - [`web`]：`web_structure` 结构提取 + `web_fetch` 正文抓取 + `web_search` 元搜索
//! - [`memory`]（步骤 8）：`memory_read` / `memory_write` 持久记忆
//! - [`control`]（步骤 8）：`finish` / `ask_user` 循环控制

use std::path::{Path, PathBuf};

use sea_orm::DatabaseConnection;

use crate::agent::tool::ToolRegistry;

use std::sync::Arc;

/// 脚本运行时工具（run_script_by_deno + Deno 沙箱）
pub mod script;

/// Python 脚本运行时工具（run_python_script + uv venv 沙箱，ADR-041）
pub mod python;

/// 文件读写与删除工具（read_file / write_file / edit_file / ls_dir / delete_file）
pub mod data;

/// HTTP 请求工具（http_request）
pub mod http;

/// Web 工具（web_structure / web_fetch）
pub mod web;

/// 记忆工具（memory_read / memory_write）
pub mod memory;

/// 控制工具（finish / ask_user）
pub mod control;
pub mod kb_search;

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
/// | `delete_file` | data | ✗ | | |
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
    // 删除（ADR-060：目录需 recursive=true，workspace 根与 .agents 禁删）
    registry.register(Arc::new(data::DeleteFileTool));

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
/// 注意：本函数只截断、**不落盘**，被丢弃的部分无法取回——仅适用于输出源可复现的场景
/// （如 `read_file` 可按行重读）。一次性输出（脚本 stdout、网络响应）应改用
/// [`spill_truncate`]（ADR-055）。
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

// ── 工具输出落盘自治（ADR-055）──

/// 脚本类工具输出的落盘阈值（50KB）
///
/// 超过该阈值的输出**不丢弃**：全量落盘到 [`TOOL_RESULT_CACHE_DIR`]，直接返回的内容按本阈值
/// 首尾各半截断，并附 `read_file` 续读指引（ADR-055）。
///
/// **取值约束**：正文 + 指引的总长必须小于外层 `OutputTruncator` 的阈值
/// （`agent.tool-output-max-bytes`，默认 51200），否则内层已落盘的输出会被外层二次截断，
/// 并再落一份不完整的盘。
pub(crate) const TOOL_OUTPUT_SPILL_BYTES: usize = 50_000;

/// 工具输出落盘目录（相对 workspace，workspace 已按会话隔离）
pub(crate) const TOOL_RESULT_CACHE_DIR: &str = ".agents/tool-result-cache";

/// 工具输出超限处置的结果
pub(crate) struct SpilledOutput {
    /// 注入消息的文本：未超限为原样，超限为首尾各半 + 占位符与续读指引
    pub text: String,
    /// 全量输出的 workspace 绝对路径（落盘成功时 Some，审计/调试用，不暴露给 LLM）
    pub full_path: Option<PathBuf>,
    /// 注入文本中的相对路径（供 `read_file` 续读）
    pub relative_path: Option<PathBuf>,
    /// 是否发生了截断（落盘失败时仍为 true）
    pub was_truncated: bool,
}

/// 工具输出超限处置：全量落盘 + 首尾各半截断 + `read_file` 续读指引（ADR-055）
///
/// 与 [`truncate_text`] 的关键差异是**被截断的部分仍然可取回**：完整输出写入
/// `{workspace}/.agents/tool-result-cache/{tool_name}_{timestamp}.txt`，返回文本中给出该文件的
/// 相对路径，并点名 `read_file` 及其 `offset` / `limit` 参数，引导模型按需读取全貌。
///
/// `max_bytes == 0` 表示不截断（与 `OutputTruncator` 的语义一致）。
/// 落盘失败降级为「首尾各半 + 已丢弃」提示，不向上抛错（截断失败不阻断 loop）。
///
/// 复用方：[`crate::agent::context::truncator::OutputTruncator`]（外层兜底）与
/// 四个脚本类工具（`run_script_by_deno` / `run_python_script` / `web_structure` /
/// `run_skill_script`）共用本实现，保证措辞、路径、截断形态一致。
pub(crate) fn spill_truncate(
    tool_name: &str,
    output: &str,
    workspace: &Path,
    max_bytes: usize,
) -> SpilledOutput {
    if max_bytes == 0 || output.len() <= max_bytes {
        return SpilledOutput {
            text: output.to_string(),
            full_path: None,
            relative_path: None,
            was_truncated: false,
        };
    }

    let half = max_bytes / 2;
    let cache_dir = workspace.join(TOOL_RESULT_CACHE_DIR);
    let filename = format!(
        "{tool_name}_{}.txt",
        crate::shared::models::base::now_millis()
    );
    let full_path = cache_dir.join(&filename);
    let relative_path = PathBuf::from(TOOL_RESULT_CACHE_DIR).join(&filename);

    if let Err(e) = std::fs::create_dir_all(&cache_dir) {
        tracing::warn!(path = %cache_dir.display(), error = %e, "工具输出缓存目录创建失败");
        return degraded_spill(output, half);
    }

    if let Err(e) = std::fs::write(&full_path, output) {
        tracing::warn!(path = %full_path.display(), error = %e, "工具输出落盘失败，降级为纯占位符");
        return degraded_spill(output, half);
    }

    let (head, tail, truncated_bytes) = split_head_tail(output, half);
    let display = relative_path.display();
    SpilledOutput {
        text: format!(
            "{head}\n\n[前半部分...]\n\n... {truncated_bytes} 字节已截断（完整输出共 {} 字节）...\n\
             完整输出已保存至: {display}\n\
             请使用 read_file 工具按需读取该文件（path=\"{display}\"，支持 offset / limit 按行分页），\
             不要直接读取全部内容以节省上下文。\n\n\
             [后半部分...]\n\n{tail}",
            output.len(),
        ),
        full_path: Some(full_path),
        relative_path: Some(relative_path),
        was_truncated: true,
    }
}

/// 按 `half` 首尾各半切分（UTF-8 字符边界安全），返回 (头, 尾, 被截断字节数)
fn split_head_tail(s: &str, half: usize) -> (&str, &str, usize) {
    let head_end = boundary_before(s, half);
    let tail_start = boundary_before(s, s.len().saturating_sub(half));
    let head = &s[..head_end];
    let tail = &s[tail_start..];
    (head, tail, s.len() - head.len() - tail.len())
}

/// 落盘失败时的降级结果：首尾各半 + 已丢弃提示，不暴露续读路径
fn degraded_spill(output: &str, half: usize) -> SpilledOutput {
    let (head, tail, truncated_bytes) = split_head_tail(output, half);
    SpilledOutput {
        text: format!(
            "{head}\n\n[前半部分...]\n\n... {truncated_bytes} 字节已截断，完整输出过长已丢弃（落盘失败）...\n\n[后半部分...]\n\n{tail}"
        ),
        full_path: None,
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
