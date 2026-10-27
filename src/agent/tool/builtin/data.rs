//! 文件读写工具（read_file / write_file / edit_file / ls_dir / delete_file）——步骤 8
//!
//! workspace 内的文件读写。`read_file` / `ls_dir` 是只读工具（可并行），
//! `write_file` / `edit_file` / `delete_file` 是有状态工具（串行）。工具路径自动拼接会话
//! 工作目录前缀，并做路径边界检查，防止 `../` 穿越。
//! `write_file` / `edit_file` 的可写类型取自 `shared/policy/artifact.rs` 的
//! `ALLOWED_ARTIFACT_EXTENSIONS`，提示词与报错文案由该清单拼接生成（ADR-043）。
//!
//! 路径校验工具已下沉 `shared/schema/artifact.rs`（方案 A，用户已确认）——
//! write_file/read_file/ls_dir 与 gateway media 路由共用同一套越界校验；
//! 类型白名单自 ADR-043 迁入 `shared/policy/artifact.rs`。

// selfcheck:ignore-contract  // 本次改动仅 `ALLOWED_ARTIFACT_EXTENSIONS` 去引用（LazyLock deref），工具行为/白名单集合无变化，无契约变更

use std::path::Path;
use std::sync::OnceLock;

use crate::agent::tool::{Tool, ToolContext};
use crate::shared::policy::artifact::is_allowed_artifact_extension;
use crate::shared::policy::artifact::ALLOWED_ARTIFACT_EXTENSIONS;
use crate::shared::policy::join_list;
use crate::shared::schema::artifact::resolve_workspace_path;
use crate::shared::schema::chat::ToolResult;

use serde_json::json;

/// 可写/可编辑的扩展名清单文本（从 [`ALLOWED_ARTIFACT_EXTENSIONS`] 拼接，ADR-043）
///
/// 提示词与运行时判定同源：清单增删即文案同步，杜绝硬编码第二份清单漂移。
fn allowed_exts_text() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| join_list(&ALLOWED_ARTIFACT_EXTENSIONS))
}

/// read_file 默认返回行数（未显式传 `limit` 时）
///
/// 取 2000 行：绝大多数文档一次读完，避免大文件被拆成多轮续读；
/// 单次体量的最终兜底由「字节安全阀」（`agent.tool-output-max-bytes`）承担。
const READ_FILE_DEFAULT_LIMIT: usize = 2000;

/// read_file 显式传 `limit` 时的封顶行数
const READ_FILE_MAX_LIMIT: usize = 5000;

/// 读取 workspace 内的文件（不限文件类型）
///
/// 按行分页返回：`offset`（起始行，1-based）与 `limit`（最多行数），行号口径
/// 与 [`EditFileTool`] 的 `start_line` / `end_line` 一致。
/// 被行分页或字节安全阀截断时，回执**MUST** 给出已返回的行区间、文件总行数与
/// 续读参数（ADR-054）——模型据此一次调用即可精确续读，无需自建脚本分页。
/// workspace 从 [`ToolContext`] 动态获取（per-conversation 隔离）。
pub struct ReadFileTool {
    /// 字节安全阀：单次返回的字节上限，取自全局配置 `agent.tool-output-max-bytes`
    ///
    /// 仅用于防御单行超长（压缩后的 JSON、单行 MB 级日志），**不作**常规截断手段；
    /// 常规体量由行分页控制。0 表示不限制。
    max_bytes: usize,
}

impl ReadFileTool {
    /// 创建 read_file 工具
    ///
    /// `max_bytes` 为字节安全阀，由注册处传入全局 `agent.tool-output-max-bytes`。
    pub fn new(max_bytes: usize) -> Self {
        Self { max_bytes }
    }

    /// 按行分页裁剪内容并生成返回文本（纯函数，便于单测）
    ///
    /// - `offset`：起始行（1-based，默认 1）；超出总行数时返回提示而非报错
    /// - `limit`：最多返回行数（默认 [`READ_FILE_DEFAULT_LIMIT`]，封顶 [`READ_FILE_MAX_LIMIT`]）
    /// - 返回末行之后仍有剩余时，追加续读回执（含下次调用应传的 offset）
    fn paginate(content: &str, path: &str, args: &serde_json::Value, max_bytes: usize) -> String {
        // 与 edit_file::apply_line_range 同一口径：结尾换行产生的空元素不计入真实行数
        let lines: Vec<&str> = content.split('\n').collect();
        let total = if content.ends_with('\n') && lines.len() > 1 {
            lines.len() - 1
        } else {
            lines.len()
        };

        let offset = args["offset"].as_u64().unwrap_or(1).max(1) as usize;
        let limit = args["limit"]
            .as_u64()
            .map(|v| v as usize)
            .unwrap_or(READ_FILE_DEFAULT_LIMIT)
            .clamp(1, READ_FILE_MAX_LIMIT);

        if offset > total {
            return format!(
                "[读取提示：offset={offset} 超出文件范围，`{path}` 共 {total} 行；\
                 起始行请取 1–{total} 之间]"
            );
        }

        let start = offset - 1;
        let end = (start + limit).min(total);

        // 字节安全阀：逐行回退到能容纳的最大行数。单行自身即超限时至少返回该行
        // （超长内容交由外层 OutputTruncator 落盘兜底），避免模型读不到任何内容而反复重试。
        let mut fit_end = start;
        if max_bytes > 0 {
            let mut acc = 0usize;
            for i in start..end {
                let add = lines[i].len() + usize::from(i > start); // 非首行需多算一个换行符
                if acc + add > max_bytes {
                    break;
                }
                acc += add;
                fit_end = i + 1;
            }
            if fit_end == start {
                fit_end = start + 1;
            }
        } else {
            fit_end = end;
        }

        let mut text = lines[start..fit_end].join("\n");
        // 读到文件末尾时还原原文的结尾换行，避免续读拼接时内容漂移
        if fit_end == total && content.ends_with('\n') {
            text.push('\n');
        }

        if fit_end < total {
            text.push_str(&format!(
                "\n\n[已返回第 {}–{} 行，共 {total} 行；续读请调用 read_file(path=\"{path}\", offset={})]",
                start + 1,
                fit_end,
                fit_end + 1
            ));
        }
        text
    }
}

#[async_trait::async_trait]
impl Tool for ReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }

    fn description(&self) -> &str {
        "读取 workspace 内的文件（不限文件类型），按行分页返回。\
         可用 offset（起始行，1-based）与 limit（最多行数，默认 2000）接续读取；\
         被截断时回执会给出已返回的行区间与下次续读的 offset。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "workspace 内的相对路径"
                },
                "offset": {
                    "type": "integer",
                    "description": "起始行号（1-based，默认 1）；接续读取上次返回之后的内容时传入"
                },
                "limit": {
                    "type": "integer",
                    "description": "最多返回行数（默认 2000，最大 5000）"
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
            Ok(content) => ToolResult::ok(
                &ctx.session_id,
                Self::paginate(&content, path, &args, self.max_bytes),
            ),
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

/// 写入文件到 workspace（可写类型见 [`allowed_exts_text`]）
///
/// 将内容写入 workspace 内的指定路径。workspace 从 [`ToolContext`] 动态获取。
/// 产物事件 / 消息不在此处即时登记——由 LoopEngine 每批 batch 结束后的
/// workspace walker 统一扫描派发（ADR-028 决策 5 修订，解耦 write_file 绑定）。
pub struct WriteFileTool;

#[async_trait::async_trait]
impl Tool for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }

    fn description(&self) -> &str {
        static DESC: OnceLock<String> = OnceLock::new();
        DESC.get_or_init(|| {
            format!(
                "写入文件到 workspace。仅支持 {} 文件类型。\
                 用于在工具间传递中间结果或保存处理后的数据。",
                allowed_exts_text()
            )
        })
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

        // 文件类型限制：仅允许写入 ALLOWED_ARTIFACT_EXTENSIONS（与 media 读取白名单同一份集合）
        if !is_allowed_artifact_extension(path) {
            return ToolResult::error(
                &ctx.session_id,
                format!("文件类型不支持：仅允许写入 {} 文件", allowed_exts_text()),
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

/// 精准编辑 workspace 内的已有文件（可编辑类型见 [`allowed_exts_text`]）
///
/// 支持两种**互斥**编辑模式（ADR-034 决策 3）：
/// ① **查找替换**：传 `old` + `new`，`old` 必须命中（否则报错），`replace_all` 控制全替换 / 仅首个；
/// ② **行区间替换**：传 `start_line` + `end_line` + `new`（1-based、含端点），将这几行替换为 `new`（可为多行，空串即删行）。
///
/// 编辑产生的文件变化同样不在此处即时登记——由 LoopEngine 每批 batch 结束后的
/// workspace walker 统一扫描派发（与 write_file 解耦产物绑定；文件 size 变化即触发
/// `artifact-updated` 覆盖语义）。
pub struct EditFileTool;

#[async_trait::async_trait]
impl Tool for EditFileTool {
    fn name(&self) -> &str {
        "edit_file"
    }

    fn description(&self) -> &str {
        static DESC: OnceLock<String> = OnceLock::new();
        DESC.get_or_init(|| {
            format!(
                "修改 workspace 内的已有文件（{}）。\
                 支持两种互斥编辑模式：① 查找替换：传 old+new（old 必须命中，replace_all 控制全替换/仅首个）；\
                 ② 行区间替换：传 start_line+end_line+new（1-based 含端点），将这几行替换为 new（可为多行，空串即删行）。",
                allowed_exts_text()
            )
        })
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
                format!("文件类型不支持：仅允许编辑 {} 文件", allowed_exts_text()),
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

// ── 删除工具 ──

/// workspace 内的运行期状态目录（工具输出缓存 + 会话绑定技能副本）
///
/// 由 [`DeleteFileTool`] 硬保护：删除会破坏运行期状态（ADR-060 决策 2）。
const PROTECTED_STATE_DIR: &str = ".agents";

/// 删除 workspace 内的文件或目录（ADR-060）
///
/// 边界（MUST）：
/// - 默认只删**单个文件**；删除**目录**需显式 `recursive=true`（空目录同样要求，消歧义）
/// - 符号链接**只删链接本身**，不跟随目标（`symlink_metadata` 判定）
/// - workspace **根目录**与 `.agents/**` 拒绝删除
/// - 目标不存在 → 返回错误，不静默成功
///
/// 删除不即时登记产物：沿用 batch 末 workspace walker 契约（ADR-037），不新增删除事件。
pub struct DeleteFileTool;

impl DeleteFileTool {
    /// 删除目标的边界判定（纯函数，便于单测）
    ///
    /// 依据「workspace 相对路径的首个 Normal 组件」判定：
    /// - 无 Normal 组件（`.` / 空串 / workspace 本身）→ workspace 根，拒绝
    /// - 首组件为 `.agents` → 运行期状态目录，拒绝
    fn guard(workspace: &Path, full: &Path) -> Result<(), &'static str> {
        let Ok(rel) = full.strip_prefix(workspace) else {
            return Err("路径越界：不允许的路径");
        };
        let first = rel.components().find_map(|c| match c {
            std::path::Component::Normal(n) => Some(n),
            _ => None, // `.` / 空串不计入
        });
        match first {
            None => Err("拒绝删除：workspace 根目录不可删除"),
            Some(name) if name == PROTECTED_STATE_DIR => {
                Err("禁止删除 .agents/ 内部路径（工具输出缓存与会话绑定技能副本）")
            }
            Some(_) => Ok(()),
        }
    }
}

#[async_trait::async_trait]
impl Tool for DeleteFileTool {
    fn name(&self) -> &str {
        "delete_file"
    }

    fn description(&self) -> &str {
        "删除 workspace 内的文件或目录（不可恢复）。默认只删单个文件；删除目录必须显式传 \
         recursive=true（连同其下全部内容）。仅用于清理自己产生的中间文件，或用户明确要求删除的目标；\
         workspace 根目录与 .agents 目录不可删除，符号链接只删链接本身。"
    }

    fn schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "workspace 内的相对路径（文件或目录）"
                },
                "recursive": {
                    "type": "boolean",
                    "default": false,
                    "description": "删除目录时必须为 true（连同其下全部内容）；删除文件时忽略"
                }
            },
            "required": ["path"]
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
        let recursive = args["recursive"].as_bool().unwrap_or(false);

        // 路径自动拼接会话工作目录前缀 + 越界校验（与 write_file / edit_file 同一套）
        let full = match resolve_workspace_path(&ctx.workspace, path) {
            Some(p) => p,
            None => return ToolResult::error(&ctx.session_id, "路径越界：不允许的路径"),
        };
        if let Err(msg) = Self::guard(&ctx.workspace, &full) {
            return ToolResult::error(&ctx.session_id, msg);
        }

        // symlink_metadata：不跟随符号链接，避免「删链接=删目标」
        let meta = match tokio::fs::symlink_metadata(&full).await {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return ToolResult::error(&ctx.session_id, format!("删除失败：目标不存在：{path}"))
            }
            Err(e) => return ToolResult::error(&ctx.session_id, format!("删除失败：{e}")),
        };

        if meta.file_type().is_symlink() {
            return match tokio::fs::remove_file(&full).await {
                Ok(()) => ToolResult::ok(
                    &ctx.session_id,
                    format!("已删除符号链接：{path}（未跟随目标）"),
                ),
                Err(e) => ToolResult::error(&ctx.session_id, format!("删除失败：{e}")),
            };
        }

        if meta.file_type().is_dir() {
            if !recursive {
                return ToolResult::error(
                    &ctx.session_id,
                    format!("目标是目录：删除目录需显式传 recursive=true（路径：{path}）"),
                );
            }
            return match tokio::fs::remove_dir_all(&full).await {
                Ok(()) => ToolResult::ok(&ctx.session_id, format!("已删除目录：{path}")),
                Err(e) => ToolResult::error(&ctx.session_id, format!("删除失败：{e}")),
            };
        }

        match tokio::fs::remove_file(&full).await {
            Ok(()) => ToolResult::ok(
                &ctx.session_id,
                format!("已删除文件：{path}（{} 字节）", meta.len()),
            ),
            Err(e) => ToolResult::error(&ctx.session_id, format!("删除失败：{e}")),
        }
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
