//! 工具接口定义——Tool trait + ToolContext + ToolSpec
//!
//! Tool trait 是 agent 运行时的统一工具调度接口；
//! ToolSpec 是传递给 LLM 的工具描述（不含执行逻辑）。
//! 消息领域的共享类型（ContentBlock / ToolResult / ToolCall / Message 等）
//! 已上提到 shared::schema::chat，agent 和 gateway 两头复用。

use crate::shared::schema::chat::ToolResult;

use std::path::PathBuf;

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
    /// - `ctx`：执行上下文（session_id、workspace 路径等）
    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult;
}

/// 工具规格——传递给 LLM 的工具描述（不含执行逻辑）
///
/// 由 [`ToolRegistry::tool_specs`] 生成，供 Provider 层注入 LLM 的 tools 参数。
/// [`ToolSpec`] 与 [`Tool`] trait 分离：前者只承载 name + description + schema，
/// 让 Provider 层无需接触 [`Tool`] 的执行逻辑。
#[derive(Debug, Clone)]
pub struct ToolSpec {
    /// 工具名称
    pub name: String,
    /// 工具描述
    pub description: String,
    /// 参数 JSON Schema
    pub schema: serde_json::Value,
}
