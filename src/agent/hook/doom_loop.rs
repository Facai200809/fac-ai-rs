//! 死循环检测 Hook——检测 agent 重复调用相同工具+参数
//!
//! [`DoomLoopHook`] 借鉴 OpenCode 的 doom_loop 思路：在滑动窗口内检测
//! 相同 (tool_name, args) 元组的重复次数，超阈值时拦截。

use super::{Hook, HookDecision, HookPoint, HookContext};
use crate::shared::schema::chat::ToolCall;
use std::collections::{HashMap, VecDeque};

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
