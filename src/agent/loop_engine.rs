//! Master Loop 引擎——工具使用状态机核心循环（步骤 6）
//!
//! LoopEngine 是 master loop 的心脏：一个确定、可控、可观测的 tool-use 循环。
//! 从用户输入开始，reason → tool → feedback 循环，直到 EndTurn 或预算耗尽。
//!
//! 设计要点（对应方案决策 6.5~6.6）：
//! - LoopEngine 不持有 Session——`run()` 接收 `&mut Session`，调用方负责创建和持有
//! - 持久化是可选的——`store: Option<ConversationContext>`，有值时实时持久化
//! - 审计写入不阻塞 loop——失败仅 warn 日志
//! - 消息落盘失败则中断——数据完整性优先
//! - 工具执行失败返回 isError——agent 自我修正，不中断 loop

use std::sync::Arc;

use crate::agent::hook::{HookContext, HookDecision, HookEngine};
use crate::agent::provider::{LlmProvider, StopReason, StreamEventSink};
use crate::agent::session::Session;
use crate::agent::store::{truncate_str, ConversationContext};
use crate::agent::tool::{ToolContext, ToolRegistry};
use crate::shared::schema::chat::{Message, ToolCall, ToolResult};

// ════════════════════════════════════════════════════════════════
// LoopOutcome（循环结果）
// ════════════════════════════════════════════════════════════════

/// 一次完整 loop 的结果
#[derive(Debug)]
pub enum LoopOutcome {
    /// 正常完成（模型 EndTurn）
    Completed {
        /// 模型最终文本回答
        text: String,
    },
    /// 预算耗尽
    BudgetExhausted {
        /// 已执行轮次
        turns: usize,
        /// 已消耗成本（美元）
        cost_usd: f64,
        /// 预算耗尽时的部分文本（如有）
        partial: Option<String>,
    },
}

// ════════════════════════════════════════════════════════════════
// LoopEngine（状态机核心）
// ════════════════════════════════════════════════════════════════

/// Master Loop 引擎——工具使用状态机的核心实现
///
/// 持有 Provider（推理）、Registry（执行）、Hook（拦截/审计）三大组件，
/// 加上可选的持久化上下文（ConversationContext）。
///
/// LoopEngine 是单 agent 闭环。多 agent 编排在更上层（Orchestrator 持有
/// 多个 LoopEngine 实例），内核零改动。
pub struct LoopEngine {
    /// LLM Provider（推理）
    provider: Box<dyn LlmProvider>,
    /// 工具注册表（执行）
    registry: ToolRegistry,
    /// Hook 引擎（拦截/审计）
    hooks: HookEngine,
    /// 持久化上下文（可选）
    ///
    /// 有值时运行中实时持久化消息和工具执行审计；
    /// 无值时纯内存运行（测试场景）。
    store: Option<ConversationContext>,
    /// 流式事件 sink
    ///
    /// Provider 在流式推理时经此 sink 发布事件（text/reason/tool delta）。
    /// 持久化模式用 `RedisStreamSink`，纯内存模式用 `NoopSink`。
    event_sink: Arc<dyn StreamEventSink>,
}

impl LoopEngine {
    /// 创建 LoopEngine
    ///
    /// - `store` 为 `Some` 时启用持久化，为 `None` 时纯内存运行
    /// - `event_sink` 用于发布流式事件（持久化模式用 `RedisStreamSink`，纯内存模式用 `NoopSink`）
    pub fn new(
        provider: Box<dyn LlmProvider>,
        registry: ToolRegistry,
        hooks: HookEngine,
        store: Option<ConversationContext>,
        event_sink: Arc<dyn StreamEventSink>,
    ) -> Self {
        Self {
            provider,
            registry,
            hooks,
            store,
            event_sink,
        }
    }

    /// 运行完整循环
    ///
    /// 从用户输入开始，reason → tool → feedback 循环，
    /// 直到 EndTurn 或预算耗尽。
    ///
    /// # 状态流转
    /// ```text
    /// INIT → REASON → CAP(预算/状态) → 终止判断
    ///                                      ├─ EndTurn → Completed
    ///                                      ├─ Budget  → BudgetExhausted
    ///                                      └─ ToolUse → DISPATCH → FEEDBACK ↺
    /// ```
    pub async fn run(
        &self,
        session: &mut Session,
        user_input: &str,
    ) -> anyhow::Result<LoopOutcome> {
        // ── INIT ──
        let user_msg = Message::user(user_input);
        if let Some(ref store) = self.store {
            store.save_msg(&user_msg, None).await?;
        }
        session.append(user_msg);

        let outcome = self.run_inner(session).await?;

        // ── 最终状态落盘 ──
        // LoopEngine 持有 store 所有权，循环结束后在此统一更新最终状态
        if let Some(ref store) = self.store {
            let (status, turns, cost) = match &outcome {
                LoopOutcome::Completed { .. } => {
                    ("completed", session.budget.turns as i32, session.budget.cost_usd)
                }
                LoopOutcome::BudgetExhausted { turns, cost_usd, .. } => {
                    ("budget_exhausted", *turns as i32, *cost_usd)
                }
            };
            store.update_status(status, turns, cost).await?;
        }

        Ok(outcome)
    }

    /// 内层循环（不含最终状态更新，由 run() 统一处理）
    async fn run_inner(
        &self,
        session: &mut Session,
    ) -> anyhow::Result<LoopOutcome> {
        loop {
            let turn = session.budget.turns;

            // ── 更新 sink 的轮次 ──
            self.event_sink.set_turn(turn);

            // ── REASON ── LLM 推理（流式）
            let response = self
                .provider
                .chat_stream(
                    &session.history,
                    &self.registry.tool_specs(),
                    self.event_sink.as_ref(),
                )
                .await?;

            let assistant_msg = response.to_message();

            // ── 持久化：assistant 消息落盘 ──
            if let Some(ref store) = self.store {
                store.save_msg(&assistant_msg, Some(turn as i32)).await?;
            }

            session.append(assistant_msg);

            // 消费预算
            session.consume_turn(response.cost_usd);

            // ── CAP：预算/状态同步 ──
            if let Some(ref store) = self.store {
                store
                    .update_status(
                        "running",
                        session.budget.turns as i32,
                        session.budget.cost_usd,
                    )
                    .await?;
            }

            // ── 终止判断 ──

            // EndTurn：正常完成
            if response.stop_reason == StopReason::EndTurn {
                return Ok(LoopOutcome::Completed {
                    text: response.text.unwrap_or_default(),
                });
            }

            // 预算耗尽
            if session.is_budget_exhausted() {
                return Ok(LoopOutcome::BudgetExhausted {
                    turns: session.budget.turns,
                    cost_usd: session.budget.cost_usd,
                    partial: response.text,
                });
            }

            // 非 ToolUse 非 EndTurn（如 MaxTokens）→ 视为完成
            if response.stop_reason != StopReason::ToolUse {
                return Ok(LoopOutcome::Completed {
                    text: response.text.unwrap_or_default(),
                });
            }

            // ── PLAN + DISPATCH + FEEDBACK ──
            let ctx = session.tool_context();
            let tool_results = self.dispatch_tools(&response.tool_calls, &ctx, turn).await?;

            // ── FEEDBACK ── 工具结果注入上下文
            for result in &tool_results {
                let msg = Message::tool_result(result);
                if let Some(ref store) = self.store {
                    store.save_msg(&msg, Some(turn as i32)).await?;
                }
                session.append(msg);
            }

            // ── 终止工具检查 ──
            // finish / ask_user 等终止工具调用后直接结束循环
            for call in &response.tool_calls {
                if let Some(tool) = self.registry.get(&call.name) {
                    if tool.is_terminal() {
                        let text = tool_results
                            .iter()
                            .find(|r| r.tool_use_id == call.id)
                            .map(|r| r.content.clone())
                            .unwrap_or_default();
                        tracing::info!(
                            tool = %call.name,
                            "终止工具触发，循环结束"
                        );
                        return Ok(LoopOutcome::Completed { text });
                    }
                }
            }
        }
    }

    // ── 工具调度 ────────────────────────────────────────────

    /// 工具调度——按 read_only 分组，只读并行 + 有状态串行
    ///
    /// 1. 按 `Tool::read_only()` 将调用分为只读组和有状态组
    /// 2. 只读组并行 batch 执行（`futures::future::join_all`）
    /// 3. 有状态组串行逐个执行
    /// 4. 结果按原始调用顺序排序（保证 `tool_use_id` 对应正确）
    ///
    /// `turn` 参数用于工具执行审计记录。
    async fn dispatch_tools(
        &self,
        calls: &[ToolCall],
        ctx: &ToolContext,
        turn: usize,
    ) -> anyhow::Result<Vec<ToolResult>> {
        let mut results = Vec::with_capacity(calls.len());

        // 按 read_only 分两组
        let (read_only, stateful): (Vec<&ToolCall>, Vec<&ToolCall>) = calls
            .iter()
            .partition(|call| {
                self.registry
                    .get(&call.name)
                    .map(|t| t.read_only())
                    .unwrap_or(false)
            });

        // ── 只读工具：并行 batch 执行 ──
        let ro_futures: Vec<_> = read_only
            .iter()
            .map(|&call| {
                Self::execute_single_tool(
                    &self.hooks,
                    &self.registry,
                    self.store.as_ref(),
                    call,
                    ctx,
                    turn,
                )
            })
            .collect();

        let ro_results = futures::future::join_all(ro_futures).await;
        results.extend(ro_results);

        // ── 有状态工具：串行执行 ──
        for &call in &stateful {
            let result =
                Self::execute_single_tool(&self.hooks, &self.registry, self.store.as_ref(), call, ctx, turn)
                    .await;
            results.push(result);
        }

        // 按原始顺序排序结果（保证 tool_use_id 对应正确）
        results.sort_by_key(|r| {
            calls.iter().position(|c| c.id == r.tool_use_id).unwrap_or(usize::MAX)
        });

        Ok(results)
    }

    // ── 单个工具执行（含 Hook 拦截 + 审计写入）──────────────

    /// 执行单个工具，含 PreToolUse / PostToolUse hook + 工具执行审计
    ///
    /// 设计为关联函数（非 `&self` 方法），以便在并行调度中作为独立 future 创建。
    ///
    /// # Hook 决策处理
    /// - `Allow`：正常执行
    /// - `Deny`：拦截——不执行工具，`denied_by_hook` 记录为 `"pre_tool_use"`
    /// - `Modify`：用修改后的参数继续执行
    ///
    /// # 错误传播分层
    /// - 工具执行失败 → 返回 `ToolResult::error`（agent 自我修正）
    /// - 审计写入失败 → 仅 `warn!` 日志（不阻塞 loop）
    async fn execute_single_tool(
        hooks: &HookEngine,
        registry: &ToolRegistry,
        store: Option<&ConversationContext>,
        call: &ToolCall,
        ctx: &ToolContext,
        turn: usize,
    ) -> ToolResult {
        let hook_ctx = HookContext {
            session_id: ctx.session_id.clone(),
            conversation_id: ctx.conversation_id,
            turn: ctx.turn,
        };

        let start = std::time::Instant::now();

        // ── HOOK_PRE ──
        let (mut result, denied_by_hook) = match hooks.pre_tool_use(call, &hook_ctx).await {
            HookDecision::Allow => {
                let result = match registry.get(&call.name) {
                    Some(tool) => tool.call(call.args.clone(), ctx).await,
                    None => ToolResult::error(&call.id, format!("未知工具：{}", call.name)),
                };
                (result, None)
            }
            HookDecision::Deny { reason } => {
                let result = ToolResult::error(&call.id, format!("工具被拦截：{reason}"));
                (result, Some("pre_tool_use"))
            }
            HookDecision::Modify { new_args } => {
                let result = match registry.get(&call.name) {
                    Some(tool) => tool.call(new_args, ctx).await,
                    None => ToolResult::error(&call.id, format!("未知工具：{}", call.name)),
                };
                (result, None)
            }
        };

        // 确保 tool_use_id 与原始调用 ID 匹配
        // （工具实现可能不知道自己的 call id，由 LoopEngine 统一覆盖）
        result.tool_use_id = call.id.clone();

        let duration_ms = start.elapsed().as_millis() as i64;

        // ── HOOK_POST ──
        hooks.post_tool_use(call, &result, &hook_ctx).await;

        // ── 工具执行审计写入（失败不阻塞 loop） ──
        if let Some(store) = store {
            let result_summary = truncate_str(&result.content, 4096);
            if let Err(e) = store
                .save_tool_execution(
                    turn as i32,
                    &call.name,
                    Some(&call.id),
                    &call.args,
                    &result_summary,
                    result.is_error,
                    denied_by_hook,
                    duration_ms,
                )
                .await
            {
                tracing::warn!(error = %e, tool = %call.name, "工具执行审计写入失败");
            }
        }

        result
    }
}
