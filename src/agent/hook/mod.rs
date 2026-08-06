//! Hook 引擎——工具调用的可插拔拦截点与推理相位注入
//!
//! 提供 [`Hook`] trait 与 [`HookEngine`] 调度器。LoopEngine 在工具调用前后
//! 以及推理请求前后通过 HookEngine 执行所有注册的 hook，实现审计日志、限流、
//! 参数注入、死循环检测、推理相位拦截等横切关注点。
//!
//! Hook 是可选的——空的 HookEngine 对 loop 行为无影响。

/// Hook trait 与相关类型定义（Hook / HookPoint / HookDecision / HookContext / InferenceRequest）
#[path = "trait.rs"]
pub mod hook_trait;
/// 审计 hook（AuditHook）
pub mod audit;
/// 死循环检测 hook（DoomLoopHook）
pub mod doom_loop;

pub use hook_trait::{Hook, HookPoint, HookDecision, HookContext, InferenceRequest};
pub use audit::AuditHook;
pub use doom_loop::DoomLoopHook;

use crate::agent::provider::ProviderResponse;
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

    /// 执行所有 PreToolUse hook，**收集全部决策后按优先级合并**（演进重构步骤 7）
    ///
    /// 决策合并优先级（`coding-rule.md` §10.3）：
    /// `Deny(Block) > Suspend > SetResult > Modify > Allow`
    ///
    /// - `Deny` / `Suspend` / `SetResult` 同优先级冲突 → 取首个 + `warn!`（视为配置错误）
    /// - `Modify` 多个 → 以最后一个 `new_args` 为准（无冲突告警）
    pub async fn pre_tool_use(&self, call: &ToolCall, ctx: &HookContext) -> HookDecision {
        let mut deny: Option<String> = None;
        let mut suspend: Option<String> = None;
        let mut set_result: Option<String> = None;
        let mut modify: Option<serde_json::Value> = None;

        for hook in &self.hooks {
            if hook.point() != HookPoint::PreToolUse {
                continue;
            }
            match hook.pre_tool_use(call, ctx).await {
                HookDecision::Allow => {}
                HookDecision::Deny { reason } => {
                    if deny.is_none() {
                        deny = Some(reason);
                    } else {
                        tracing::warn!(
                            hook = %hook.name(),
                            "PreToolUse 多个 Deny 决策冲突，取首个（视为配置错误）"
                        );
                    }
                }
                HookDecision::Suspend { reason } => {
                    if suspend.is_none() {
                        suspend = Some(reason);
                    } else {
                        tracing::warn!(
                            hook = %hook.name(),
                            "PreToolUse 多个 Suspend 决策冲突，取首个（视为配置错误）"
                        );
                    }
                }
                HookDecision::SetResult { content } => {
                    if set_result.is_none() {
                        set_result = Some(content);
                    } else {
                        tracing::warn!(
                            hook = %hook.name(),
                            "PreToolUse 多个 SetResult 决策冲突，取首个（视为配置错误）"
                        );
                    }
                }
                HookDecision::Modify { new_args } => {
                    // 多个 Modify 以最后一个为准（agent-contract.md §4）
                    modify = Some(new_args);
                }
            }
        }

        if let Some(reason) = deny {
            HookDecision::Deny { reason }
        } else if let Some(reason) = suspend {
            HookDecision::Suspend { reason }
        } else if let Some(content) = set_result {
            HookDecision::SetResult { content }
        } else if let Some(new_args) = modify {
            HookDecision::Modify { new_args }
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

    /// 执行所有 BeforeInference hook（演进重构步骤 6）——推理相位注入
    ///
    /// 每个 hook 可修改 `req`（history / tools），间接影响推理请求
    /// （`coding-rule.md` §10.4：Hook 不得直接持有或改写 Session）。
    ///
    /// 返回合并后的最高优先级决策（`Deny > Suspend > SetResult`）；
    /// `Modify` 不适用于请求视图，忽略并 `warn!`（修改请求请直接操作 `req`）。
    /// 本期 LoopEngine 不消费返回值，仅为后续扩展（如推理拦截）预留。
    pub async fn run_before_inference(
        &self,
        ctx: &HookContext,
        req: &mut InferenceRequest,
    ) -> HookDecision {
        let mut decision = HookDecision::Allow;
        for hook in &self.hooks {
            if hook.point() != HookPoint::BeforeInference {
                continue;
            }
            match hook.before_inference(ctx, req).await {
                HookDecision::Allow => {}
                HookDecision::Modify { .. } => {
                    tracing::warn!(
                        hook = %hook.name(),
                        "BeforeInference 返回 Modify 被忽略（修改请求请直接操作 req）"
                    );
                }
                d @ (HookDecision::Deny { .. }
                | HookDecision::Suspend { .. }
                | HookDecision::SetResult { .. }) => {
                    if decision_priority(&d) > decision_priority(&decision) {
                        decision = d;
                    } else {
                        tracing::warn!(
                            hook = %hook.name(),
                            "BeforeInference 同优先级决策冲突，取首个（视为配置错误）"
                        );
                    }
                }
            }
        }
        decision
    }

    /// 执行所有 AfterInference hook（演进重构步骤 6）——推理后相位
    ///
    /// 每个 hook 可修改 `resp`（如改为 EndTurn / 清空 tool_calls 触发终止）。
    /// 任一 hook 返回 `Err` → 立即返回（聚合错误上下文），后续 hook 不再执行。
    pub async fn run_after_inference(
        &self,
        ctx: &HookContext,
        resp: &mut ProviderResponse,
    ) -> Result<(), String> {
        for hook in &self.hooks {
            if hook.point() != HookPoint::AfterInference {
                continue;
            }
            hook.after_inference(ctx, resp)
                .await
                .map_err(|e| format!("hook {} 推理后处理失败：{e}", hook.name()))?;
        }
        Ok(())
    }
}

/// 决策优先级（越大越优先）：Deny(Block) > Suspend > SetResult > Modify > Allow
///
/// 用于 BeforeInference 决策合并。PreToolUse 的合并逻辑直接按分支顺序判断，
/// 复用本函数可保证两处优先级规则一致（`coding-rule.md` §10.3）。
fn decision_priority(d: &HookDecision) -> u8 {
    match d {
        HookDecision::Deny { .. } => 5,
        HookDecision::Suspend { .. } => 4,
        HookDecision::SetResult { .. } => 3,
        HookDecision::Modify { .. } => 2,
        HookDecision::Allow => 1,
    }
}
