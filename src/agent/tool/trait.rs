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
/// 由 LoopEngine 在调度工具时注入，工具实现可读取其中的 session、身份、workspace、轮次等信息。
///
/// 身份字段（`conversation_id` / `tenant_id` / `user_id`）由 `Session::tool_context()`
/// 构造时自动填充，工具实现者无需关心身份来源。`conversation_id` 为 `None` 时表示
/// 纯内存模式（测试场景），工具可据此判断是否跳过 DB 操作。
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// 当前 session 运行时 ID（UUID）
    pub session_id: String,

    /// 关联的 Conversation ID（雪花 ID，None 表示纯内存模式）
    pub conversation_id: Option<i64>,

    /// 租户 ID（memory / DB 相关工具按此隔离）
    pub tenant_id: i64,

    /// 发起用户 ID（memory 工具按此 scope：entity_type = "user", entity_id = user_id）
    pub user_id: i64,

    /// 隔离 workspace 路径（当前 conversation 的沙箱目录）
    pub workspace: PathBuf,

    /// 批次号（ADR-006，工具审计与 hook 日志对齐用；从 1 起，0 = 尚无用户输入）
    pub batch: usize,

    /// 当前轮次号（batch 内相对轮次，用于预算追踪）
    pub turn: usize,

    /// skill 管理器引用（activate_skill 工具使用；LoopEngine dispatch 前补充）
    ///
    /// `Session::tool_context()` 默认 None（既有调用方零改动），
    /// LoopEngine 在调度工具前统一注入（plan 08 决策 D3）。
    pub skills: Option<std::sync::Arc<crate::agent::external::skill::SkillManager>>,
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

    /// 是否为终止工具——调用后 LoopEngine 应终止循环
    ///
    /// `finish`（任务完成）和 `ask_user`（请求用户输入）重写为 `true`，
    /// LoopEngine 在 dispatch 后检测到终止工具即提取结果内容并退出循环。
    /// 普通工具使用默认值 `false`。
    fn is_terminal(&self) -> bool {
        false
    }

    /// 是否为产物产出工具——完整成功后 LoopEngine 触发三动作（ADR-028 决策 5）
    ///
    /// 默认 false（向后兼容）；`WriteFileTool` 重写为 true。
    /// 用 trait 标记而非 loop_engine 硬编码工具名，未来产物工具可扩展（如 run_script 落盘文件）。
    fn produces_artifact(&self) -> bool {
        false
    }

    /// 执行工具
    ///
    /// - `args`：LLM 生成的调用参数（JSON Value）
    /// - `ctx`：执行上下文（session_id、conversation_id、tenant_id、user_id、workspace 路径等）
    ///
    /// ctx 中的身份信息让 memory 等工具能按租户/用户 scope，
    /// workspace 是按 conversation 隔离的沙箱目录。详见步骤 4。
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
