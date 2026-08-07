//! Hook trait 与相关类型定义
//!
//! [`Hook`] trait 是工具调用拦截点与推理相位的统一接口；
//! [`HookPoint`] / [`HookDecision`] / [`HookContext`] / [`InferenceRequest`] 是配套的类型定义。
//! 消息领域的共享类型（`ToolCall` / `ToolResult`）在 `shared::schema::chat`。

use crate::agent::provider::ProviderResponse;
use crate::agent::tool::ToolSpec;
use crate::shared::schema::chat::{ConversationHistory, ToolCall, ToolResult};

/// Hook 拦截点
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPoint {
    /// 工具执行前——可拦截、挂起、替换结果、修改参数、放行
    PreToolUse,
    /// 工具执行后——审计、后处理
    PostToolUse,
    /// 推理请求构造后、`provider.chat_stream` 前——可修改请求视图（演进重构步骤 6）
    BeforeInference,
    /// LLM 响应到达后——可修改响应 / 请求终止（演进重构步骤 6）
    AfterInference,
}

/// PreToolUse / BeforeInference 的决策
#[derive(Debug, Clone)]
pub enum HookDecision {
    /// 放行——正常执行
    Allow,
    /// 拦截（Block）——最高优先级，安全拒绝，**MUST NOT** 执行工具
    Deny {
        /// 反馈原因（注入 tool_result）
        reason: String,
    },
    /// 挂起——等待外部决策（联动步骤 4/5 的 suspended_calls 挂起流程）
    Suspend {
        /// 挂起展示文本（如 ask_user 的提问）
        reason: String,
    },
    /// 跳过执行，直接使用给定结果（前端工具 / 决策回填）
    SetResult {
        /// 直接注入的工具结果内容
        content: String,
    },
    /// 修改参数后放行（多个 Modify 以最后一个为准）
    Modify {
        /// 替换后的调用参数
        new_args: serde_json::Value,
    },
}

/// Hook 执行时的上下文
///
/// `conversation_id` 为 `None` 时表示纯内存模式（测试场景）。
#[derive(Debug, Clone)]
pub struct HookContext {
    /// 当前 session 运行时 ID（UUID）
    pub session_id: String,
    /// 关联的 Conversation ID（雪花 ID，None 表示纯内存模式）
    pub conversation_id: Option<i64>,
    /// 批次号（ADR-006，hook 日志与审计对齐用；从 1 起，0 = 尚无用户输入）
    pub batch: usize,
    /// 当前轮次号（batch 内相对轮次）
    pub turn: usize,
}

/// 推理请求的可变视图（BeforeInference hooks 通过 `&mut` 修改它）
///
/// 持有克隆副本而非 `&mut Session`，避免借用冲突（一期接受内存开销，
/// 后续可改 `Arc` 写时复制）。对齐 `coding-rule.md` §10.4：
/// Hook 只能通过修改此视图间接影响推理请求，不得直接持有或改写 Session。
#[derive(Debug, Clone)]
pub struct InferenceRequest {
    /// 推理请求的对话历史（可增删消息）
    pub history: ConversationHistory,
    /// 推理请求的工具清单（可增删工具）
    pub tools: Vec<ToolSpec>,
}

/// Hook 接口——所有 hook 实现此 trait
///
/// 每个 hook 通过 [`Hook::point`] 声明在哪个拦截点生效。
/// 所有方法均有默认实现，实现者按需覆盖关注的方法（向后兼容）。
#[async_trait::async_trait]
pub trait Hook: Send + Sync {
    /// Hook 名称（用于日志标识）
    fn name(&self) -> &str;

    /// 在哪个拦截点生效
    fn point(&self) -> HookPoint;

    /// PreToolUse 的拦截决策
    ///
    /// 默认放行（`Allow`）。
    async fn pre_tool_use(&self, _call: &ToolCall, _ctx: &HookContext) -> HookDecision {
        HookDecision::Allow
    }

    /// PostToolUse 的回调
    ///
    /// 默认空操作。用于审计/日志等通知型场景，不能改变已发生的执行结果。
    async fn post_tool_use(&self, _call: &ToolCall, _result: &ToolResult, _ctx: &HookContext) {}

    /// 推理前相位（演进重构步骤 6）——默认放行
    ///
    /// 可修改 `req.history` / `req.tools` 间接影响推理请求；
    /// 返回决策用于后续扩展（本期 LoopEngine 不消费返回值）。
    async fn before_inference(&self, _ctx: &HookContext, _req: &mut InferenceRequest) -> HookDecision {
        HookDecision::Allow
    }

    /// 推理后相位（演进重构步骤 6）——默认空操作
    ///
    /// 可修改 `resp`（如改为 EndTurn / 清空 tool_calls 触发终止）；
    /// 返回 `Err` 表示本 hook 处理失败（由 HookEngine 聚合上报）。
    async fn after_inference(&self, _ctx: &HookContext, _resp: &mut ProviderResponse) -> Result<(), String> {
        Ok(())
    }
}
