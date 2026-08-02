//! Hook 引擎——工具调用的可插拔拦截点
//!
//! 提供 [`Hook`] trait 与 [`HookEngine`] 调度器。LoopEngine 在工具调用前后
//! 通过 HookEngine 执行所有注册的 hook，实现审计日志、限流、参数注入、
//! 死循环检测等横切关注点。
//!
//! Hook 是可选的——空的 HookEngine 对 loop 行为无影响。

/// Hook trait 与相关类型定义（Hook / HookPoint / HookDecision / HookContext）
#[path = "trait.rs"]
pub mod hook_trait;
/// 审计 hook（AuditHook）
pub mod audit;
/// 死循环检测 hook（DoomLoopHook）
pub mod doom_loop;

pub use hook_trait::{Hook, HookPoint, HookDecision, HookContext};
pub use audit::AuditHook;
pub use doom_loop::DoomLoopHook;

use crate::shared::schema::chat::{ToolCall, ToolResult};
use std::sync::Arc;

/// Hook 引擎——管理所有注册的 hook，按拦截点统一调度
///
/// HookEngine 可以为空（默认），LoopEngine 照常工作。Hook 是锦上添花，不是必需。
#[derive(Default)]
pub struct HookEngine {
    /// 已注册的 hook 列表
    hooks: Vec<Arc<dyn Hook>>,
}

impl HookEngine {
    /// 创建空引擎
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册 hook
    pub fn register(&mut self, hook: Arc<dyn Hook>) {
        self.hooks.push(hook);
    }

    /// 执行所有 PreToolUse hook，合并决策
    ///
    /// 多个 hook 的决策合并规则（链式处理）：
    /// - 全部 `Allow` → 放行
    /// - 任一 `Deny` → 立即拦截（取第一个 `Deny` 的 reason）
    /// - `Modify` 参数向后传递给后续 hook，最终若有修改 → 返回 `Modify`
    /// - 优先级：`Deny > Modify > Allow`
    pub async fn pre_tool_use(&self, call: &ToolCall, ctx: &HookContext) -> HookDecision {
        let mut current_args = call.args.clone();
        let mut modified = false;

        for hook in &self.hooks {
            if hook.point() != HookPoint::PreToolUse {
                continue;
            }
            // 用当前（可能已被前序 hook 修改的）参数构造临时调用视图
            let current_call = ToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                args: current_args.clone(),
            };
            match hook.pre_tool_use(&current_call, ctx).await {
                HookDecision::Allow => {}
                HookDecision::Deny { reason } => {
                    return HookDecision::Deny { reason };
                }
                HookDecision::Modify { new_args } => {
                    current_args = new_args;
                    modified = true;
                }
            }
        }

        if modified {
            HookDecision::Modify {
                new_args: current_args,
            }
        } else {
            HookDecision::Allow
        }
    }

    /// 执行所有 PostToolUse hook（用于审计/日志）
    ///
    /// PostToolUse 是通知型回调，不能改变已发生的执行结果。
    pub async fn post_tool_use(&self, call: &ToolCall, result: &ToolResult, ctx: &HookContext) {
        for hook in &self.hooks {
            if hook.point() != HookPoint::PostToolUse {
                continue;
            }
            hook.post_tool_use(call, result, ctx).await;
        }
    }
}
