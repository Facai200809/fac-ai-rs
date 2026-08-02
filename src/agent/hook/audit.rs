//! 审计 Hook——记录每次工具调用
//!
//! [`AuditHook`] 在 PreToolUse 点记录调用日志，不影响执行决策（始终放行）。

use super::{Hook, HookDecision, HookPoint, HookContext};
use crate::shared::schema::chat::ToolCall;
use tracing::info;

/// 审计 hook——记录每次工具调用
///
/// 在 PreToolUse 点记录调用日志，不影响执行决策（始终放行）。
pub struct AuditHook;

#[async_trait::async_trait]
impl Hook for AuditHook {
    fn name(&self) -> &str {
        "audit"
    }

    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }

    async fn pre_tool_use(&self, call: &ToolCall, ctx: &HookContext) -> HookDecision {
        info!(
            session = %ctx.session_id,
            turn = ctx.turn,
            tool = %call.name,
            "工具调用"
        );
        HookDecision::Allow
    }
}
