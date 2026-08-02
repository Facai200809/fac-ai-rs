//! Master loop 核心工具类型
//!
//! 定义 [`Tool`] trait 及其周边类型（[`ContentBlock`] / [`ToolResult`] / [`ToolCall`] /
//! [`ToolContext`]）。这些类型是 loop、registry、hook、session、provider 之间的通用语言，
//! 不依赖任何 provider 库，是纯领域模型——与 genai 等具体 provider 类型间的转换在 provider 层完成。

use std::path::PathBuf;

/// 消息内容块——LLM 输出和工具结果的基本单元
///
/// 与 Claude / OpenAI 的 content block 结构对齐。`#[serde(tag = "type")]`
/// 让每个变体序列化时自动带上 `type` 字段标识。
/// variant 名经 `rename_all = "snake_case"` 转为 `text` / `tool_use` / `tool_result`，
/// 与 Claude / OpenAI 的 content block 结构完全对齐。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// 纯文本
    Text { text: String },
    /// 工具调用请求（LLM 发起）
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    /// 工具执行结果（回传给 LLM）
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
}

/// 工具执行返回的结果
///
/// 由 [`Tool::call`] 返回，会被包装成 [`ContentBlock::ToolResult`] 回传给 LLM。
#[derive(Debug, Clone)]
pub struct ToolResult {
    /// 对应的 tool_use_id（让 LLM 知道这是哪个工具调用的结果）
    pub tool_use_id: String,
    /// 返回给 LLM 的文本内容
    pub content: String,
    /// 是否为错误——true 时 loop 不中断，agent 自我修正
    pub is_error: bool,
}

impl ToolResult {
    /// 成功结果（`is_error = false`）
    pub fn ok(tool_use_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            tool_use_id: tool_use_id.into(),
            content: content.into(),
            is_error: false,
        }
    }

    /// 可恢复错误（`is_error = true`，不中断 loop）
    pub fn error(tool_use_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            tool_use_id: tool_use_id.into(),
            content: content.into(),
            is_error: true,
        }
    }
}

/// 工具执行时的运行时上下文
///
/// 由 LoopEngine 在调度工具时注入，工具实现可读取其中的 session、workspace、轮次等信息。
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// 当前 session ID
    pub session_id: String,
    /// 沙箱 workspace 路径（脚本文件读写边界）
    pub workspace: PathBuf,
    /// 当前轮次号（用于预算追踪）
    pub turn: usize,
}

/// 从 LLM 响应中解析出的工具调用
#[derive(Debug, Clone)]
pub struct ToolCall {
    /// 工具调用唯一标识（provider 返回，用于关联 tool_result）
    pub id: String,
    /// 工具名称（对应 [`Tool::name`]）
    pub name: String,
    /// LLM 生成的调用参数（JSON Value）
    pub args: serde_json::Value,
}

/// 统一工具接口——内置工具、MCP 工具、A2A agent 都实现此 trait
///
/// 设计要点：
/// - `read_only()` 默认 `false`（安全默认），只读工具显式覆盖为 `true`
///   以获得并行 batch 执行调度
/// - [`call`](Self::call) 返回 [`ToolResult`]，失败时设 `is_error = true` 让 agent 自我修正，
///   而非 panic 或中断 loop
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    /// 工具名称（唯一标识，LLM 用此名称发起调用）
    fn name(&self) -> &str;

    /// 工具描述（注入 LLM 的 system prompt，决定 LLM 何时调用）
    fn description(&self) -> &str;

    /// 参数 JSON Schema（LLM 据此生成调用参数）
    fn schema(&self) -> serde_json::Value;

    /// 是否只读——决定调度策略：
    /// - true  → 并行 batch 执行
    /// - false → 串行逐个执行
    fn read_only(&self) -> bool {
        false
    }

    /// 执行工具
    ///
    /// - `args`：LLM 生成的调用参数（JSON Value）
    /// - `ctx`：执行上下文（session_id、workspace 路径等，见步骤 4）
    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult;
}
