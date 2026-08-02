//! Hook 引擎——工具调用的可插拔拦截点
//!
//! 提供 [`Hook`] trait 与 [`HookEngine`] 调度器。LoopEngine 在工具调用前后
//! 通过 HookEngine 执行所有注册的 hook，实现审计日志、限流、参数注入、
//! 死循环检测等横切关注点。
//!
//! Hook 是可选的——空的 HookEngine 对 loop 行为无影响。

use crate::shared::schema::chat::{ToolCall, ToolResult};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use tracing::info;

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
#[derive(Debug, Clone)]
pub struct HookContext {
    /// 当前 session ID
    pub session_id: String,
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

// ── 内置 Hook ─────────────────────────────────────────────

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

/// 死循环检测 hook——检测 agent 重复调用相同工具+参数
///
/// 借鉴 OpenCode 的 doom_loop 思路：在滑动窗口内检测
/// 相同 (tool_name, args) 元组的重复次数，超阈值时拦截。
///
/// 内部用 [`tokio::sync::Mutex`] 保护调用历史，支持多 session 并发。
pub struct DoomLoopHook {
    /// 滑动窗口大小（最近 N 次调用）
    window_size: usize,
    /// 重复阈值（窗口内相同调用达到此次数则判定为死循环）
    threshold: usize,
    /// 调用历史（session_id → 最近 N 次调用签名）
    history: tokio::sync::Mutex<HashMap<String, VecDeque<String>>>,
}

impl DoomLoopHook {
    /// 创建死循环检测 hook
    ///
    /// - `window_size`：滑动窗口大小（追踪最近 N 次调用签名）
    /// - `threshold`：重复阈值（窗口内相同签名达到此次数则拦截）
    pub fn new(window_size: usize, threshold: usize) -> Self {
        Self {
            window_size,
            threshold,
            history: tokio::sync::Mutex::new(HashMap::new()),
        }
    }
}

impl Default for DoomLoopHook {
    fn default() -> Self {
        Self::new(10, 3)
    }
}

#[async_trait::async_trait]
impl Hook for DoomLoopHook {
    fn name(&self) -> &str {
        "doom_loop"
    }

    fn point(&self) -> HookPoint {
        HookPoint::PreToolUse
    }

    async fn pre_tool_use(&self, call: &ToolCall, ctx: &HookContext) -> HookDecision {
        let signature = format!("{}:{}", call.name, call.args);
        let mut history = self.history.lock().await;
        let window = history.entry(ctx.session_id.clone()).or_default();

        // 统计当前签名在窗口中的出现次数
        let count = window.iter().filter(|s| **s == signature).count();

        if count >= self.threshold {
            return HookDecision::Deny {
                reason: "检测到重复调用，你可能陷入了循环。请换一种方法。".into(),
            };
        }

        // 追加签名到历史窗口，维护窗口大小
        window.push_back(signature);
        if window.len() > self.window_size {
            window.pop_front();
        }

        HookDecision::Allow
    }
}
