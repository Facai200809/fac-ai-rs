//! 产物域：DSL 规则 DTO（ArtifactRule，ADR-013 数据契约，保留）+ 产物常量 + 路径工具。
//!
//! 路径工具自 `agent/tool/builtin/data.rs` 下沉（方案 A，用户已确认）——
//! write_file/read_file/ls_dir 与 gateway media 路由（步骤 5）共用同一套
//! 越界校验与类型白名单，避免两处规则漂移。

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// write_file 工具名（loop_engine 三动作检测 + media 路由共用）
pub const WRITE_FILE_TOOL: &str = "write_file";
/// 单发产物事件的 event_type（ADR-028 决策 3，前端按 source + event_type 路由）
pub const ARTIFACT_EVENT_TYPE: &str = "artifact-file-written";
/// 单发产物"覆盖更新"事件的 event_type（ADR-034 决策 3；已登记 path 再次写入时发送，
/// payload 与 artifact-file-written 同构，前端据此不新增产物卡片、按 path 更新）
pub const ARTIFACT_EVENT_UPDATED_TYPE: &str = "artifact-updated";
/// 产物事件产出方 source（ADR-028 决策 3，Custom → RAW 通道的 source 固定值）
pub const ARTIFACT_EVENT_SOURCE: &str = "artifact";
/// 产物类型白名单（write_file 写入白名单与 media 读取白名单是同一份集合；
/// 原名 data.rs 私有 `ALLOWED_WRITE_EXTENSIONS`，下沉时统一命名）
pub const ALLOWED_ARTIFACT_EXTENSIONS: &[&str] = &["md", "json", "html", "ts", "tsx", "js", "svg", "pptx"];

/// DSL 规则（对应前端用户填表 → gateway 存库 → agent 加载）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactRule {
    /// 匹配条件
    #[serde(rename = "match")]
    pub match_: MatchCondition,
    /// 输出配置
    pub output: OutputConfig,
}

/// 匹配条件
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchCondition {
    /// 工具名称（ToolStart 时比对）
    pub tool_name: String,
    /// args 字段匹配（键值精确匹配；空 `{}` 表示仅凭 tool_name）
    #[serde(default)]
    pub args: Map<String, Value>,
}

/// 输出配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputConfig {
    /// 自定义事件 type 前缀（如 "artifact-class-plan"）
    pub event_prefix: String,
    /// 流式输出字段名（如 "content"）；为空则只输出 start + end
    pub stream_field: Option<String>,
}

/// 解析工具/媒体路径——相对路径校验后拼 workspace 前缀；workspace 内绝对路径直接使用；越界返回 None
///
/// - 相对路径：校验安全后拼 `workspace` 前缀（如 `data.json` → `{workspace}/data.json`）
/// - 绝对路径：仅允许位于 workspace 前缀内的（如 `{workspace}/sub/file.txt`），其余拒绝
/// - 返回 `None` 表示路径越界
/// （自 agent/tool/builtin/data.rs 原样下沉，write_file/read_file/ls_dir 与 media 路由共用）
pub fn resolve_workspace_path(workspace: &Path, path: &str) -> Option<PathBuf> {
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

/// 检查相对路径是否安全（不允许 `..` 越过 workspace 根；纯词法检查）
///
/// 遍历路径组件，`..` 在根层级即视为越界；拒绝绝对路径。
pub fn is_safe_relative_path(rel: &str) -> bool {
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

/// 扩展名是否在 ALLOWED_ARTIFACT_EXTENSIONS 白名单内（write_file 写入校验 + media 读取校验共用）
pub fn is_allowed_artifact_extension(path: &str) -> bool {
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    ALLOWED_ARTIFACT_EXTENSIONS.contains(&ext.as_str())
}

/// 由工具调用参数推导 workspace 相对路径（新增，ADR-028 Q3 相对路径形态）：
/// - 相对路径 → 原样（与工具参数一致，如 `data.json`）
/// - workspace 内绝对路径 → strip_prefix(workspace)
/// - 其他（越界等）→ None（不登记产物）
pub fn workspace_relative_path(workspace: &Path, path: &str) -> Option<String> {
    let p = Path::new(path);
    if p.is_absolute() {
        // 仅接受 workspace 内的绝对路径，剥掉前缀得到相对路径
        let rel = p.strip_prefix(workspace).ok()?;
        let rel = rel.to_string_lossy().into_owned();
        if rel.is_empty() {
            return None; // 指向 workspace 根本身，无产物文件语义
        }
        Some(rel)
    } else if is_safe_relative_path(path) {
        Some(path.to_string())
    } else {
        None
    }
}

/// 文件扩展名（去点、小写；无扩展名返回空串）——如 `data.json` → `"json"`、`sub/Report.HTML` → `"html"`
///
/// 产物事件 / artifact 消息的 `suffix` 字段来源（与 `is_allowed_artifact_extension`
/// 同一份扩展名解析逻辑，仅做归一化不参与白名单判定）。
pub fn file_suffix(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// 字节数 → 智能单位字符串（用户偏好，如 `50B` / `32K` / `64M`）
///
/// 进制 1024；K / M / G / T 依次进位。整数值不带小数（`32K` / `64M`），
/// 非整数值保留一位小数（如 `1.5K`），避免大数字尾巴过长。
pub fn format_file_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        return format!("{bytes}B");
    }
    if value.fract() == 0.0 {
        format!("{:.0}{}", value, UNITS[unit])
    } else {
        format!("{:.1}{}", value, UNITS[unit])
    }
}
