//! Hook trait 与相关类型定义
//!
//! [`Hook`] trait 是工具调用拦截点的统一接口；
//! [`HookPoint`] / [`HookDecision`] / [`HookContext`] 是配套的类型定义。
//! 消息领域的共享类型（`ToolCall` / `ToolResult`）在 `shared::schema::chat`。

use crate::shared::schema::chat::{ToolCall, ToolResult};

/// Hook 拦截点
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPoint {
    /// 工具执行前——可拦截、修改参数、放行
    PreToolUse,
    /// 工具执行后——审计、后处理
    PostToolUse,
}

/// PreToolUse 的拦截决策
#[derive(Debug, Clone)]
pub enum HookDecision {
    /// 放行——正常执行工具
    Allow,
    /// 拦截——不执行工具，直接返回 feedback 消息给 LLM
    Deny {
        /// 反馈给 LLM 的原因（注入 tool_result）
        reason: String,
    },
    /// 修改参数后放行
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
    /// 当前轮次号
    pub turn: usize,
}

/// Hook 接口——所有 hook 实现此 trait
///
/// 每个 hook 通过 [`Hook::point`] 声明在哪个拦截点生效。
/// [`Hook::pre_tool_use`] 默认放行（`Allow`），[`Hook::post_tool_use`] 默认空操作，
/// 实现者按需覆盖关注的方法。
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
}
