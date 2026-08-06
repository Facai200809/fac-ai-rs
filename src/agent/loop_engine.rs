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
use crate::agent::session::{RunStatus, Session, SuspendedCall};
use crate::agent::store::{CheckpointDelta, ConversationContext, ToolExecRecord};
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
    /// 挂起——等待外部决策（HITL，演进重构步骤 4）
    Suspended {
        /// 已产出的部分文本（如 ask_user 的提问）
        text: String,
        /// 等待决策的挂起调用清单
        suspended_calls: Vec<SuspendedCall>,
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
        // 持久化模式：从最新 checkpoint 恢复执行现场（Budget / 状态 / 消息窗口）
        if let Some(ref store) = self.store {
            let restore = store.load_checkpoint(session.config.max_context_window).await?;
            session.restore_from_snapshot(restore);
        }

        let user_msg = Message::user(user_input);
        session.append(user_msg.clone());

        // seed_messages：首轮 StepEnd checkpoint 纳入用户输入（唯一写入口）
        let outcome = self.run_inner(session, vec![(user_msg, None)]).await?;

        // ── 最终状态落盘（checkpoint 唯一写入口）──
        // Suspended 的 checkpoint（含挂起 state）已在 run_inner 内完成，此处跳过
        if let Some(ref store) = self.store {
            if !matches!(outcome, LoopOutcome::Suspended { .. }) {
                let (status, turns, cost) = match &outcome {
                    LoopOutcome::Completed { .. } => (
                        "completed",
                        session.budget.turns as i32,
                        session.budget.cost_usd,
                    ),
                    LoopOutcome::BudgetExhausted { turns, cost_usd, .. } => {
                        ("budget_exhausted", *turns as i32, *cost_usd)
                    }
                    LoopOutcome::Suspended { .. } => unreachable!("已在上方跳过"),
                };
                store
                    .checkpoint(&CheckpointDelta {
                        messages: Vec::new(),
                        tool_executions: Vec::new(),
                        status,
                        turn: turns,
                        cost_usd: cost,
                        state: None,
                    })
                    .await?;
            }
        }

        Ok(outcome)
    }

    /// StepEnd 持久化（演进重构步骤 3）——唯一写入口 `checkpoint()` 的薄封装
    ///
    /// 纯内存模式（`store = None`）下为空操作。
    async fn persist_step(
        &self,
        session: &Session,
        messages: Vec<(Message, Option<i32>)>,
        execs: Vec<ToolExecRecord>,
        status: &'static str,
        state: Option<serde_json::Value>,
    ) -> anyhow::Result<()> {
        if let Some(ref store) = self.store {
            let delta = CheckpointDelta {
                messages,
                tool_executions: execs,
                status,
                turn: session.budget.turns as i32,
                cost_usd: session.budget.cost_usd,
                state,
            };
            store.checkpoint(&delta).await?;
        }
        Ok(())
    }

    /// 内层循环（不含最终状态更新，由 run() 统一处理）
    ///
    /// `seed_messages`：首轮 StepEnd checkpoint 预置消息（run() 注入的用户输入）。
    async fn run_inner(
        &self,
        session: &mut Session,
        mut seed_messages: Vec<(Message, Option<i32>)>,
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

            // ── 本轮待持久化集合（StepEnd 统一 checkpoint，唯一写入口）──
            // seed_messages 只用于首轮（用户输入），take 后后续轮次为空
            let mut delta_messages: Vec<(Message, Option<i32>)> = std::mem::take(&mut seed_messages);
            let mut delta_execs: Vec<ToolExecRecord> = Vec::new();
            delta_messages.push((assistant_msg.clone(), Some(turn as i32)));

            session.append(assistant_msg);
            session.consume_turn(response.cost_usd);

            // ── 终止判断 ──

            // EndTurn：正常完成
            if response.stop_reason == StopReason::EndTurn {
                self.persist_step(session, delta_messages, delta_execs, "running", None).await?;
                return Ok(LoopOutcome::Completed {
                    text: response.text.unwrap_or_default(),
                });
            }

            // 预算耗尽
            if session.is_budget_exhausted() {
                self.persist_step(session, delta_messages, delta_execs, "running", None).await?;
                return Ok(LoopOutcome::BudgetExhausted {
                    turns: session.budget.turns,
                    cost_usd: session.budget.cost_usd,
                    partial: response.text,
                });
            }

            // 非 ToolUse 非 EndTurn（如 MaxTokens）→ 视为完成
            if response.stop_reason != StopReason::ToolUse {
                self.persist_step(session, delta_messages, delta_execs, "running", None).await?;
                return Ok(LoopOutcome::Completed {
                    text: response.text.unwrap_or_default(),
                });
            }

            // ── PLAN + DISPATCH + FEEDBACK ──
            let ctx = session.tool_context();
            let (tool_results, execs) = self.dispatch_tools(&response.tool_calls, &ctx, turn).await?;
            delta_execs.extend(execs);

            // ── 挂起检测（HITL，演进重构步骤 4）──
            // 挂起结果不注入 tool_result 消息；run 进入 Waiting，等待外部决策
            let suspended_calls: Vec<SuspendedCall> = response
                .tool_calls
                .iter()
                .filter_map(|call| {
                    tool_results
                        .iter()
                        .any(|r| r.tool_use_id == call.id && r.suspended)
                        .then(|| SuspendedCall {
                            tool_use_id: call.id.clone(),
                            tool_name: call.name.clone(),
                            args: call.args.clone(),
                        })
                })
                .collect();

            if !suspended_calls.is_empty() {
                session.run_status = RunStatus::Waiting;
                session.suspended_calls = suspended_calls.clone();
                let text = tool_results
                    .iter()
                    .find(|r| r.suspended)
                    .map(|r| r.content.clone())
                    .unwrap_or_default();
                tracing::info!(n = suspended_calls.len(), "工具挂起，run 进入 Waiting");

                self.persist_step(
                    session,
                    delta_messages,
                    delta_execs,
                    "waiting",
                    Some(serde_json::json!({ "suspended_calls": suspended_calls })),
                )
                .await?;
                return Ok(LoopOutcome::Suspended { text, suspended_calls });
            }

            // ── FEEDBACK ── 工具结果注入上下文（非挂起结果）
            for result in &tool_results {
                let msg = Message::tool_result(result);
                delta_messages.push((msg.clone(), Some(turn as i32)));
                session.append(msg);
            }

            // ── 终止工具检查 ──
            // finish 等终止工具调用后直接结束循环（最终状态由 run() 末尾 checkpoint）
            for call in &response.tool_calls {
                if let Some(tool) = self.registry.get(&call.name) {
                    if tool.is_terminal() {
                        let text = tool_results
                            .iter()
                            .find(|r| r.tool_use_id == call.id)
                            .map(|r| r.content.clone())
                            .unwrap_or_default();
                        tracing::info!(tool = %call.name, "终止工具触发，循环结束");
                        return Ok(LoopOutcome::Completed { text });
                    }
                }
            }

            // ── StepEnd checkpoint（唯一写入口）──
            self.persist_step(session, delta_messages, delta_execs, "running", None).await?;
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
    /// 返回 `(工具结果, 工具执行审计记录)`——审计不再散落写库，
    /// 由 StepEnd `checkpoint()` 统一提交（唯一写入口，演进重构步骤 3）。
    ///
    /// `turn` 参数用于工具执行审计记录。
    async fn dispatch_tools(
        &self,
        calls: &[ToolCall],
        ctx: &ToolContext,
        turn: usize,
    ) -> anyhow::Result<(Vec<ToolResult>, Vec<ToolExecRecord>)> {
        // (result, exec) 绑定排序，保证审计与结果顺序一致
        let mut pairs: Vec<(ToolResult, ToolExecRecord)> = Vec::with_capacity(calls.len());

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
            .map(|&call| Self::execute_single_tool(&self.hooks, &self.registry, call, ctx, turn))
            .collect();
        pairs.extend(futures::future::join_all(ro_futures).await);

        // ── 有状态工具：串行执行 ──
        for &call in &stateful {
            let pair = Self::execute_single_tool(&self.hooks, &self.registry, call, ctx, turn).await;
            pairs.push(pair);
        }

        // 按原始顺序排序（保证 tool_use_id 对应正确）
        pairs.sort_by_key(|(r, _)| {
            calls.iter().position(|c| c.id == r.tool_use_id).unwrap_or(usize::MAX)
        });

        let (results, execs): (Vec<_>, Vec<_>) = pairs.into_iter().unzip();
        Ok((results, execs))
    }

    // ── 单个工具执行（含 Hook 拦截 + 审计记录构造）──────────────

    /// 执行单个工具，含 PreToolUse / PostToolUse hook + 工具执行审计记录
    ///
    /// 设计为关联函数（非 `&self` 方法），以便在并行调度中作为独立 future 创建。
    ///
    /// # Hook 决策处理
    /// - `Allow`：正常执行
    /// - `Deny`：拦截——不执行工具，`denied_by_hook` 记录为 `"pre_tool_use"`
    /// - `Modify`：用修改后的参数继续执行
    ///
    /// # 返回
    /// `(ToolResult, ToolExecRecord)`——审计记录由 StepEnd checkpoint 统一落盘（不在此写库）。
    ///
    /// # 错误传播分层
    /// - 工具执行失败 → 返回 `ToolResult::error`（agent 自我修正）
    async fn execute_single_tool(
        hooks: &HookEngine,
        registry: &ToolRegistry,
        call: &ToolCall,
        ctx: &ToolContext,
        turn: usize,
    ) -> (ToolResult, ToolExecRecord) {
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

        // ── 工具执行审计记录（截断由 checkpoint 内统一处理，不在此落盘）──
        let exec = ToolExecRecord {
            turn: turn as i32,
            tool_name: call.name.clone(),
            tool_use_id: Some(call.id.clone()),
            args: call.args.clone(),
            result_summary: result.content.clone(),
            is_error: result.is_error,
            denied_by_hook: denied_by_hook.map(String::from),
            duration_ms,
        };

        (result, exec)
    }
}
