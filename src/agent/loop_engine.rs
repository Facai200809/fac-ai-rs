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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::Context;
use uuid::Uuid;

use crate::agent::context::{builder::ContextBuilder, compactor, memory_injector::{MemoryInjection, MemoryInjector}, truncator::OutputTruncator, ContextConfig};
use crate::agent::external::mcp::McpRuntimeConfig;
use crate::agent::hook::{HookContext, HookDecision, HookEngine, InferenceRequest};
use crate::agent::provider::{LlmProvider, StopReason, StreamEventSink};
use crate::agent::session::{RunStatus, Session, SuspendedCall};
use crate::agent::store::{
    CheckpointDelta, CompactionSummaryDraft, ConversationContext, InteractionLogEntry,
    ToolExecRecord,
};
use crate::agent::tool::{ToolContext, ToolRegistry};
use crate::agent::{ResumeAction, ResumeDecision, ResumeMode};
use crate::shared::schema::chat::{
    ContentBlock, ConversationArtifact, Message, MessageRole, ToolCall, ToolResult,
};
use crate::shared::schema::stream::{AgentStreamEvent, SuspendedCallData};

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
        /// 已消耗成本（元）
        cost_cny: f64,
        /// 预算耗尽时的部分文本（如有）
        partial: Option<String>,
    },
    /// 失败——LLM 调用不可恢复错误（兜底闭环）
    ///
    /// 触发条件：`provider.chat_stream()` 返回 `Err`（如 400 Bad Request / 网络中断）。
    /// 兜底保证：推送 `StreamError` 事件 + checkpoint 标记 `status = failed`，
    /// loop 永远以 Completed / Failed / Suspended / BudgetExhausted 之一收口。
    Failed {
        /// 失败原因（人类可读，含原始错误摘要）
        reason: String,
        /// 失败前已执行轮次
        turns: usize,
        /// 失败前已消耗成本（元）
        cost_cny: f64,
        /// 失败前的部分文本（如有）
        partial: Option<String>,
    },
    /// 挂起——等待外部决策（HITL，演进重构步骤 4）
    Suspended {
        /// 已产出的部分文本（如 ask_user 的提问）
        text: String,
        /// 等待决策的挂起调用清单
        suspended_calls: Vec<SuspendedCall>,
    },
    /// 协作式停止（ADR-025）——用户经 /chat/stop 请求停止，run 在安全点收口
    ///
    /// 收口已含部分内容落盘（persist_step(status="stopped")）；job 由执行器标记 completed
    /// （停止是正常收口而非失败）。`partial` 为停止前已产出的部分文本（入口即停 / 轮头停为 None）。
    Stopped {
        /// 停止前已产出的部分文本（如有）
        partial: Option<String>,
    },
}

// ════════════════════════════════════════════════════════════════
// LoopEngine（状态机核心）
// ════════════════════════════════════════════════════════════════

/// Master Loop 引擎——工具使用状态机的核心实现
///
/// 持有 Provider（推理）、Registry（执行）、Hook（拦截/审计）三大组件，
/// 加上可选的持久化上下文（ConversationContext）与上下文管理三组件
/// （ContextBuilder 组装 / MemoryInjector 记忆格式化 / OutputTruncator 截断）。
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

    // ── 上下文管理（plan 03 + compactor 重构 2026-08-08）──
    /// 上下文组装器（system prompt 组装，无窗口裁剪）
    context_builder: ContextBuilder,
    /// 记忆格式化器（无 DB 纯函数，查询下沉 store）
    memory_injector: MemoryInjector,
    /// 工具输出截断器（阈值 + 落盘）
    output_truncator: OutputTruncator,
    /// 上下文压缩 token 阈值（超过时触发 LLM 摘要压缩）
    compaction_threshold: usize,
    /// skill 管理器（None = 未启用技能；plan 08，经 ContextConfig.skills 注入）
    skills: Option<Arc<crate::agent::external::skill::SkillManager>>,

    // ── MCP 首 turn 装配（ADR-009）──
    /// MCP 运行时配置（None = 纯内存模式或未启用；持久化模式经 enable_mcp 注入）
    mcp_cfg: Option<McpRuntimeConfig>,
    /// 装配幂等标记（同一 engine 实例只装配一次；AtomicBool 无锁检查）
    mcp_assembled: AtomicBool,
    /// agent 绑定集（ADR-031）：Some = 仅装配绑定清单；None = 按 tenant 全量（存量会话现状）
    mcp_bound: Option<Vec<crate::shared::schema::mcp::McpServerMeta>>,

    // ── 协作式停止（ADR-025）──
    /// 协作式停止协调器（持久化模式经 enable_cancel 注入；纯内存模式为 None）
    cancel: Option<Arc<crate::agent::cancel::RunCancel>>,

    // ── batch 末 workspace walker 产物比对基线（ADR-028 决策 5 修订）──
    /// 会话当前已登记产物列表（对 `chat_conversations.artifacts` 的内存镜像）。
    /// 持久化模式在 `run()` 启动时从 store 加载；内存模式从空开始随 batch 累积。
    /// 每个 batch 结束后 walker 依据它判定文件「新增 → artifact-file-written」或
    /// 「更新（size 变化）→ artifact-updated」，合并后写回 store 并更新本镜像。
    /// 用 StdMutex 保证 `&self` 内可变（walker 以 `&self` 被调用）。
    artifact_state: StdMutex<Vec<ConversationArtifact>>,
}

/// batch 末 workspace walker 扫描到的单个产物变更（新增 / 更新，ADR-028 决策 5 修订）
struct ArtifactChange {
    /// 是新增（true，发 `artifact-file-written`）还是更新（false，size 变化 → `artifact-updated`）
    is_new: bool,
    /// workspace 相对路径
    path: String,
    /// 文件扩展名（去点小写）
    suffix: String,
    /// 文件大小智能单位字符串
    size: String,
}

impl LoopEngine {
    /// 创建 LoopEngine
    ///
    /// - `store` 为 `Some` 时启用持久化，为 `None` 时纯内存运行
    /// - `event_sink` 用于发布流式事件（持久化模式用 `RedisStreamSink`，纯内存模式用 `NoopSink`）
    /// - `ctx_cfg` 聚合上下文管理配置（base_prompt / 窗口 / 记忆条数 / 截断阈值），
    ///   替代 v1 的 4 个散参数
    pub fn new(
        provider: Box<dyn LlmProvider>,
        registry: ToolRegistry,
        hooks: HookEngine,
        store: Option<ConversationContext>,
        event_sink: Arc<dyn StreamEventSink>,
        ctx_cfg: ContextConfig,
    ) -> Self {
        let skill_catalog = ctx_cfg
            .skills
            .as_ref()
            .map(|s| s.catalog_section())
            .unwrap_or_default();
        Self {
            provider,
            registry,
            hooks,
            store,
            event_sink,
            context_builder: ContextBuilder::new(
                ctx_cfg.base_prompt,
                skill_catalog,
            ),
            memory_injector: MemoryInjector::new(ctx_cfg.max_warm_records),
            output_truncator: OutputTruncator::new(ctx_cfg.tool_output_max_bytes),
            compaction_threshold: ctx_cfg.compaction_threshold,
            skills: ctx_cfg.skills,
            mcp_cfg: None,
            mcp_assembled: AtomicBool::new(false),
            mcp_bound: None,
            cancel: None,
            artifact_state: StdMutex::new(Vec::new()),
        }
    }

    /// 经 sink 发布一个流式事件（非 Provider 事件入口）
    ///
    /// AgentSession 等外部方法通过此入口发布事件，
    /// 避免暴露 `event_sink` Arc 给外部。
    /// 复用 provider::core::emit_event 的 retry 策略（Delta warn / 关键事件 retry）。
    pub async fn emit_stream_event(&self, event: AgentStreamEvent) {
        self.emit_event(event).await;
    }

    /// 发布流式事件——委托 provider::emit_event 统一 retry 策略
    ///
    /// Delta 事件 warn 不重试；关键事件 retry 最多 3 次（200ms / 500ms / 1s 退避）。
    /// 全部逻辑在 provider::core::emit_event 中实现，避免重复。
    async fn emit_event(&self, event: AgentStreamEvent) {
        crate::agent::provider::emit_event(self.event_sink.as_ref(), event).await;
    }

    /// 首轮 batch 开始时生成并持久化对话标题（ADR-023，旁路动作，失败不阻断）
    ///
    /// 标题生成与写入均为 best-effort：任一失败仅 `warn!` 日志，不影响主循环。
    /// 不写 `messages` / `tool_executions`；标题更新后发一个 Custom 事件（AG-UI RAW，
    /// source = "title"），供前端实时感知标题变更。
    async fn generate_and_persist_title(&self, user_input: &str) {
        let title = match crate::agent::title::generate_title(self.provider.as_ref(), user_input).await {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "标题生成失败，跳过");
                return;
            }
        };

        if let Some(ref store) = self.store {
            if let Err(e) = store.update_title(&title).await {
                tracing::warn!(error = %format!("{e:#}"), "标题写入失败，跳过");
                return;
            }
            tracing::info!(title = %title, "首轮 batch 自动标题已更新");
        }

        // 发 Custom 事件（单条，非三段式），source = "title"
        self.emit_event(AgentStreamEvent::Custom {
            source: "title".into(),
            event_type: "title-updated".into(),
            payload: serde_json::json!({ "title": title }),
        })
        .await;
    }

    /// 工具注册表清单：(名称, 是否只读, 是否终止) 按名称排序
    ///
    /// 诊断 / 展示用（如 REPL 的 `tools` 命令），不参与执行调度。
    pub fn tool_entries(&self) -> Vec<(String, bool, bool)> {
        let mut entries: Vec<(String, bool, bool)> = self
            .registry
            .names()
            .into_iter()
            .filter_map(|n| {
                self.registry
                    .get(&n)
                    .map(|t| (n, t.read_only(), t.is_terminal()))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    /// 持久化模式注入 MCP 装配参数（build_persistent_engine 调用；纯内存模式不调用）
    ///
    /// 只复制标量（max_servers / timeout_secs / secret_key）进 `McpRuntimeConfig`，
    /// 不持有 `&AppConfig` 引用——LoopEngine 生命周期独立于配置对象，避免自引用。
    /// `bound` 为 agent 绑定集（ADR-031）：`Some` → 仅装配绑定清单；`None` → 按 tenant 全量（存量会话现状）。
    pub fn enable_mcp(
        &mut self,
        cfg: &crate::shared::config::loader::AppConfig,
        bound: Option<Vec<crate::shared::schema::mcp::McpServerMeta>>,
    ) {
        self.mcp_cfg = Some(McpRuntimeConfig {
            max_servers: cfg.agent.mcp_max_servers,
            timeout_secs: cfg.agent.tool_timeout_secs,
            secret_key: cfg.agent.mcp_secret_key.clone(),
            // ADR-041 装配加固三字段（kebab-case；enable_mcp 复制点）
            assemble_concurrency: cfg.agent.mcp_assemble_concurrency,
            connect_max_retries: cfg.agent.mcp_connect_max_retries,
            connect_retry_backoff_ms: cfg.agent.mcp_connect_retry_backoff_ms,
        });
        self.mcp_bound = bound;
    }

    /// 注入协作式停止协调器（ADR-025；对齐 enable_mcp 模式，仅持久化模式调用）
    ///
    /// 纯内存模式不调用——`cancel` 保持 None，全部安全点检查短路为 false，
    /// 两模式共用同一套 LoopEngine 代码（agent-contract §2 双模式保证）。
    pub fn enable_cancel(&mut self, cancel: Arc<crate::agent::cancel::RunCancel>) {
        self.cancel = Some(cancel);
    }

    /// 是否已请求停止（令牌检查；None → false）
    fn cancel_requested(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| c.is_requested())
    }

    /// 取消令牌（供 provider.chat_stream_cancellable 传参；None → None）
    fn cancel_token(&self) -> Option<Arc<AtomicBool>> {
        self.cancel.as_ref().map(|c| c.token())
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
        // ── 用户显式激活（ADR-008 决策 3 辅路径）──
        // 输入以 `/技能名` 开头 → 入口层拦截直接激活，不进 LLM 决策；
        // 激活成功则剩余文本作为用户消息（激活正文经 system prompt 注入）。
        let mut effective_input = user_input.to_string();
        if let Some(manager) = &self.skills {
            if let Some((name, rest)) =
                crate::agent::external::skill::user_activation(manager, user_input)
            {
                match manager.activate(&name) {
                    Ok(_) => {
                        tracing::info!(skill = %name, "用户显式激活技能（/skill-name）");
                        effective_input = rest;
                    }
                    Err(e) => {
                        tracing::warn!(skill = %name, "用户显式激活失败，按普通输入处理：{e}");
                    }
                }
            }
        }

        // ── INIT ──
        // 持久化模式：从最新 checkpoint 恢复执行现场（Budget / 状态 / 消息窗口）
        if let Some(ref store) = self.store {
            // 窗口裁剪已废弃（改为 LLM 摘要压缩），此处加载全部消息供压缩预估
            let restore = store.load_checkpoint(10_000).await?;
            session.restore_from_snapshot(restore);
            // ADR-028 修订：以会话当前已登记产物列表初始化 batch 末 walker 的比对基线
            let artifacts = store.load_artifacts().await?;
            *self.artifact_state.lock().unwrap_or_else(|e| e.into_inner()) = artifacts;
        }

        // ── 入口安全点（ADR-025 决策 5：原子 DEL 判定 + 清除合一，pending/claimed 窗口闭合）──
        // 位置：checkpoint 恢复之后、StreamStart 之前——persist_step(status="stopped")
        // 依赖 session.budget（恢复之后执行保证 stopped checkpoint 保留会话既有 batch/turn 坐标）；
        // 此刻 run 尚未产生任何副作用（无消息落盘 / 无 checkpoint / 无工具执行），收口成本最低。
        if let Some(ref cancel) = self.cancel {
            // 消费失败 fail-open（见设计要点 4）：Redis 故障视为未命中，run 不受影响继续
            let cancelled = match cancel.consume_entry().await {
                Ok(hit) => hit,
                Err(e) => {
                    tracing::warn!(error = %e, "取消标志入口消费失败，按未命中继续（Redis 故障 fail-open）");
                    false
                }
            };
            if cancelled {
                // 发 RUN_STARTED + RUN_FINISHED：sink 需要 StreamStart 分配 runId 才能翻译
                // StreamEnd 为 RUN_FINISHED——发完整生命周期对前端是「run 被接受并被停止」的一致认知
                self.emit_event(AgentStreamEvent::StreamStart).await;
                self.emit_event(AgentStreamEvent::StreamEnd {
                    stop_reason: "stopped".into(),
                })
                .await;
                // 用户输入随 stopped checkpoint 落盘（首轮即停时用户消息不能丢）：
                // 坐标对齐 run_core 的 seed_messages 约定——start_batch 后取 batch（用户消息 turn = None）；
                // resume（空输入）不追加用户消息（对齐 run_core 的 has_input 语义）。
                // ADR-048：持久化模式下用户消息已由 POST /chat 即时落盘（恢复历史已含）→
                // 仅 start_batch 保证 stopped 快照坐标正确，不重复写；未落盘路径按旧行为 append + delta 兜底。
                let mut delta: Vec<(Message, Option<i32>, Option<i32>)> = Vec::new();
                if !effective_input.is_empty() {
                    session.start_batch();
                    let already_persisted =
                        self.store.is_some() && user_input_in_history(session, &effective_input);
                    if !already_persisted {
                        let user_msg = Message::user(effective_input.clone());
                        session.append(user_msg.clone());
                        delta.push((user_msg, Some(session.budget.batch as i32), None));
                    }
                }
                // conversation/snapshot → stopped（唯一写入口 checkpoint）
                self.persist_step(session, delta, Vec::new(), Vec::new(), "stopped", None, None).await?;
                return Ok(LoopOutcome::Stopped { partial: None });
            }
        }

        // ── StreamStart：确保 RUN_STARTED 是 SSE 流的第一个事件 ──
        // AG-UI 协议要求每个 run 以 RUN_STARTED 开头；后续 Suspended 等事件必须在 RUN_STARTED 之后。
        // stream_sink 首次收到 StreamStart 时分配 runId 并发 RUN_STARTED；
        // provider.chat_stream 内部的后续 StreamStart 被抑制（run_id 已非空）。
        self.emit_event(AgentStreamEvent::StreamStart).await;

        // ── 闭环兜底：run_core 出错时补发 StreamError 确保流正常关闭 ──
        // StreamStart 已发（RUN_STARTED），如果后续 consume_and_replay /
        // MCP 装配 / run_inner 内部非 LLM 异常导致 Err，SSE 流将无终态事件。
        // 此处统一 catch，补发 StreamError + 持久化 failed + 返回 Failed。
        let outcome = match self.run_core(session, &effective_input).await {
            Ok(o) => o,
            Err(e) => {
                let reason = format!("{e:#}");
                tracing::error!(error = %reason, "run_core 出错，补发 StreamError 闭环");
                self.emit_event(AgentStreamEvent::StreamError {
                    error: reason.clone(),
                })
                .await;
                // 持久化 failed 状态（best-effort，失败仅 warn）
                if let Some(ref store) = self.store {
                    let _ = store
                        .checkpoint(&CheckpointDelta {
                            messages: Vec::new(),
                            tool_executions: Vec::new(),
                            artifacts: Vec::new(),
                            status: "failed".into(),
                            batch: session.budget.batch as i32,
                            turn: session.budget.turns as i32,
                            total_turns: session.budget.total_turns as i32,
                            cost_cny: session.budget.cost_cny,
                            state: None,
                            summary: None,
                        })
                        .await;
                }
                LoopOutcome::Failed {
                    reason,
                    turns: session.budget.turns,
                    cost_cny: session.budget.cost_cny,
                    partial: None,
                }
            }
        };

        // ── 收口删除（ADR-025 决策 5 卫生性清理）──
        // 入口即停路径已由 GETDEL 消费删除；其余路径统一 DEL（幂等无害；失败仅 warn，TTL 兜底）
        if let Some(ref cancel) = self.cancel {
            if let Err(e) = cancel.cleanup().await {
                tracing::warn!(error = %e, "取消标志收口删除失败（TTL 兜底）");
            }
        }

        Ok(outcome)
    }

    /// run 主流程核心逻辑（StreamStart 之后的部分）
    ///
    /// 从 batch 边界到最终 checkpoint 落盘，包含所有业务逻辑。
    /// 调用方（`run`）负责在调用前发 StreamStart，并在本方法返回 Err 时
    /// 补发 StreamError 确保流闭环。
    async fn run_core(
        &self,
        session: &mut Session,
        effective_input: &str,
    ) -> anyhow::Result<LoopOutcome> {
        // ── batch 边界（ADR-006 唯一触发点，修订 2026-08-11）──
        // 仅非空用户输入触发 start_batch；Waiting（ask_user 恢复）不再触发，
        // 恢复回放轮次继续在原 batch 内递增，保持同一用户输入的 batch 连续性。
        // start_batch 必须在 checkpoint 恢复之后：先恢复快照值，再开启新批次（batch +1、turn 归 0）。
        let has_input = !effective_input.is_empty();
        if has_input {
            session.start_batch();

            // ── 首轮 batch 自动标题（ADR-023）──
            // 仅持久化模式 + 首个 batch（首次用户输入）触发一次；失败 warn 不阻断。
            if self.store.is_some() && session.budget.batch == 1 {
                self.generate_and_persist_title(effective_input).await;
            }
        }

        // ── 挂起恢复（演进重构步骤 5）──
        // Waiting + 决策表存在未消费决策 → 消费决策并重放挂起调用；
        // 仍有未解决挂起（部分恢复 / 尚无决策）→ 直接返回 Suspended，不追加新输入。
        if self.store.is_some() {
            if session.run_status == RunStatus::Waiting
                && self.consume_and_replay(session).await?
            {
                return Ok(LoopOutcome::Suspended {
                    text: String::new(),
                    suspended_calls: session.suspended_calls.clone(),
                });
            }
        }

        // 追加用户输入（resume 等恢复入口传空串 → 跳过，避免写入空用户消息）
        // ADR-048：持久化模式下用户消息已由 POST /chat 即时落盘并经 checkpoint 恢复进历史
        // （user_input_in_history 命中）→ 不再 append / seed，避免重复写入；
        // 未落盘（直接调 run 的非 POST 路径）→ 保持旧行为 append + seed 兜底落盘。
        let mut seed_messages: Vec<(Message, Option<i32>, Option<i32>)> = Vec::new();
        if has_input {
            let already_persisted =
                self.store.is_some() && user_input_in_history(session, effective_input);
            if !already_persisted {
                let user_msg = Message::user(effective_input);
                session.append(user_msg.clone());
                seed_messages.push((user_msg, Some(session.budget.batch as i32), None));
            }
        }

        // ── MCP 首 turn 装配（ADR-009 决策 2）──
        // 条件：持久化模式（store.is_some()）+ 配置启用（mcp_cfg 注入）
        // 位置：checkpoint 恢复与 start_batch 之后、run_inner 之前（保证首 REASON 前可见）
        // 幂等：同一 engine 实例只装配一次（AtomicBool swap）；resume 新建 engine 会再次装配
        if let Some(ref store) = self.store {
            if let Some(ref mcp) = self.mcp_cfg {
                if !self.mcp_assembled.swap(true, Ordering::SeqCst) {
                    let count = match &self.mcp_bound {
                        // agent 绑定集：仅装配绑定清单（ADR-031 §12.3）
                        Some(mcps) => {
                            crate::agent::external::mcp::load_and_register_for_agent(
                                &self.registry,
                                store.db(),
                                mcp,
                                session.tenant_id,
                                mcps,
                            )
                            .await?
                        }
                        // 无 agent 绑定：按 tenant 全量（存量会话现状）
                        None => crate::agent::external::mcp::load_and_register(
                            &self.registry,
                            store.db(),
                            session.tenant_id,
                            mcp,
                        )
                        .await?,
                    };
                    tracing::info!(count, "MCP 工具装配完成");
                }
            }
        }

        // seed_messages：首轮 StepEnd checkpoint 纳入用户输入（唯一写入口）
        let outcome = self.run_inner(session, seed_messages).await?;

        // ── batch 末 workspace walker（ADR-028 决策 5 修订）──
        // 成功路径（Completed / BudgetExhausted）执行：解耦 write_file 绑定，统一递归扫描
        // workspace（.agents 除外）派发产物事件 / 消息。失败 / 挂起 / 停止不扫描，
        // 避免为未完成批次生成产物。walker 失败仅 warn（产物可由后续 batch 重扫），不阻断收口。
        if matches!(
            outcome,
            LoopOutcome::Completed { .. } | LoopOutcome::BudgetExhausted { .. }
        ) {
            if let Err(e) = self.run_artifact_walker(session).await {
                tracing::warn!(error = %e, "batch 末 workspace walker 执行失败");
            }
        }

        // ── 补发终态事件（确保 SSE 连接正常关闭）──
        // 按 outcome 类型分三种终态事件路径：
        // - Failed：StreamError 已在 run_inner 内发送（→ RUN_ERROR），跳过
        // - Suspended：发 Suspended 事件（sink 翻译为 RUN_FINISHED { outcome: Interrupt }）
        // - 其他：补发 StreamEnd（sink 去重：run_id 已空时抑制，仍在时发 RUN_FINISHED { outcome: Success }）
        match &outcome {
            LoopOutcome::Failed { .. } => {}

            // P2-01: 挂起 → Suspended 事件 → RUN_FINISHED { outcome: Interrupt }
            LoopOutcome::Suspended { suspended_calls, .. } => {
                let calls: Vec<SuspendedCallData> =
                    suspended_calls.iter().map(|c| c.clone().into()).collect();
                self.emit_event(AgentStreamEvent::Suspended {
                    suspended_calls: calls,
                })
                .await;
            }

            // 协作式停止（ADR-025）→ RUN_FINISHED { outcome: Success, stopReason: "stopped" }
            // 收口 checkpoint 已在安全点完成（persist_step(status="stopped")），此处仅补发终态事件；
            // sink 翻译沿用既有 StreamEnd 路径（stopReason 为 passthrough 扩展字段，AG-UI 合规）。
            LoopOutcome::Stopped { .. } => {
                self.emit_event(AgentStreamEvent::StreamEnd {
                    stop_reason: "stopped".into(),
                })
                .await;
            }

            // 正常结束 / 预算耗尽 → 补发 StreamEnd
            _ => {
                self.emit_event(AgentStreamEvent::StreamEnd {
                    stop_reason: "end_turn".into(),
                })
                .await;
            }
        }

        // ── 最终状态落盘（checkpoint 唯一写入口）──
        // Suspended 的 checkpoint（含挂起 state）已在 run_inner 内完成，此处跳过；
        // Stopped 的收口 checkpoint（status="stopped"）已在安全点完成（对齐 Suspended 模式），
        // 此处跳过避免冗余写——「一轮收口一次写」。
        if let Some(ref store) = self.store {
            if !matches!(
                outcome,
                LoopOutcome::Suspended { .. } | LoopOutcome::Stopped { .. }
            ) {
                let (status, batch, turns, total_turns, cost) = match &outcome {
                    LoopOutcome::Completed { .. } => (
                        "completed",
                        session.budget.batch as i32,
                        session.budget.turns as i32,
                        session.budget.total_turns as i32,
                        session.budget.cost_cny,
                    ),
                    LoopOutcome::BudgetExhausted { turns, cost_cny, .. } => (
                        "budget_exhausted",
                        session.budget.batch as i32,
                        *turns as i32,
                        session.budget.total_turns as i32,
                        *cost_cny,
                    ),
                    LoopOutcome::Failed { turns, cost_cny, .. } => (
                        "failed",
                        session.budget.batch as i32,
                        *turns as i32,
                        session.budget.total_turns as i32,
                        *cost_cny,
                    ),
                    LoopOutcome::Suspended { .. } | LoopOutcome::Stopped { .. } => {
                        unreachable!("已在上方跳过")
                    }
                };
                store
                    .checkpoint(&CheckpointDelta {
                        messages: Vec::new(),
                        tool_executions: Vec::new(),
                        // 最终状态 checkpoint 只写状态，不重复追加产物
                        // （产物已在各 StepEnd 追加过，ADR-028 决策 5）
                        artifacts: Vec::new(),
                        status,
                        batch,
                        turn: turns,
                        total_turns,
                        cost_cny: cost,
                        state: None,
                        summary: None,
                    })
                    .await?;
            }
        }

        Ok(outcome)
    }

    /// 恢复挂起的 run（演进重构步骤 5）
    ///
    /// 状态驱动恢复（`agent-contract.md` §5）：无独立 ResumeInput——
    /// 恢复 = 写入决策 + 重跑 `run()` 主流程（checkpoint 恢复 → 消费决策 → replay → 继续 step loop）。
    ///
    /// 保证（`agent-contract.md` §10）：
    /// - 目标 conversation 非 `waiting` 状态 → 报错退出（无挂起可恢复）
    /// - 模式 `pass_to_tool` 本期未实现 → 明确报错，不静默降级
    pub async fn resume(
        &self,
        session: &mut Session,
        decisions: &[ResumeDecision],
    ) -> anyhow::Result<LoopOutcome> {
        let store = self
            .store
            .as_ref()
            .context("resume 仅支持持久化模式（--conversation-id 必填）")?;

        // 1. 状态校验：目标 conversation 必须处于 waiting
        let restore = store
            .load_checkpoint(10_000) // 同 run()：加载全部消息（窗口裁剪已废弃）
            .await?;
        if restore.status != "waiting" {
            anyhow::bail!(
                "conversation 无挂起可恢复（当前状态：{}，仅 waiting 可恢复）",
                restore.status
            );
        }

        // 2. 写入决策（按 tool_use_id 幂等：最后一次为准）
        store.save_resume_decisions(decisions).await?;

        // 3. 重跑 run 主流程（内部再次 checkpoint 恢复 + 消费决策 + replay），不追加用户消息
        self.run(session, "").await
    }

    /// 上下文压缩检查——预估 token，超阈值时调 LLM 摘要压缩整个历史
    ///
    /// 每轮 turn 结束后调用。压缩后 `session.history` 被替换为
    /// `[system(base_prompt), user(最新输入)]`，摘要存入 `session.compaction_summary`
    /// 由 ContextBuilder 每轮注入 system prompt（防止 ContextBuilder 覆盖 system 消息时丢失摘要）。
    ///
    /// 返回本轮是否发生了压缩（true = 生成了新摘要，需随当轮 checkpoint 落库）。仅当
    /// 本轮 `did_compact=true` 时 `persist_step` 才携带摘要草稿，否则不重复落旧摘要。
    /// 失败（Err 分支）返回 false：回退未压缩历史，不落摘要，保持既有行为。
    async fn maybe_compact(&self, session: &mut Session) -> anyhow::Result<bool> {
        if !compactor::needs_compaction(&session.history, self.compaction_threshold) {
            return Ok(false);
        }

        let est_tokens = compactor::estimate_history_tokens(&session.history);
        tracing::info!(
            est_tokens,
            threshold = self.compaction_threshold,
            "上下文 token 超阈值，触发 LLM 摘要压缩"
        );

        // base_prompt 取 ContextBuilder 的原始模板（而非 session 中已被组装过的 system 消息），
        // 避免把工具清单 / 记忆段等动态内容固化进压缩后的 system 消息
        let base_prompt = &self.context_builder.base_prompt_str();

        match compactor::compact_history(
            &session.history,
            self.provider.as_ref(),
            base_prompt,
            session.compaction_summary.as_deref(),
        )
        .await
        {
            Ok((new_history, summary_text)) => {
                let new_tokens = compactor::estimate_history_tokens(&new_history);
                tracing::info!(
                    old_tokens = est_tokens,
                    new_tokens,
                    summary_len = summary_text.len(),
                    "上下文压缩完成"
                );
                session.history = new_history;
                session.compaction_summary = Some(summary_text);
                Ok(true)
            }
            Err(e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    "上下文压缩失败，继续使用未压缩历史"
                );
                Ok(false)
            }
        }
    }

    /// StepEnd 持久化（演进重构步骤 3）——唯一写入口 `checkpoint()` 的薄封装
    ///
    /// 纯内存模式（`store = None`）下为空操作。
    /// CheckpointDelta 填 batch / turn / total_turns（与 Budget 同源，ADR-006）。
    /// `artifacts`：本轮新增产物（write_file 三动作收集，随 checkpoint 同事务追加，
    /// ADR-028 决策 5 + Q4）。
    async fn persist_step(
        &self,
        session: &Session,
        messages: Vec<(Message, Option<i32>, Option<i32>)>,
        execs: Vec<ToolExecRecord>,
        artifacts: Vec<ConversationArtifact>,
        status: &'static str,
        state: Option<serde_json::Value>,
        summary: Option<CompactionSummaryDraft>, // 本轮刚生成的压缩摘要（None = 未压缩）
    ) -> anyhow::Result<()> {
        if let Some(ref store) = self.store {
            let delta = CheckpointDelta {
                messages,
                tool_executions: execs,
                artifacts,
                status,
                batch: session.budget.batch as i32,
                turn: session.budget.turns as i32,
                total_turns: session.budget.total_turns as i32,
                cost_cny: session.budget.cost_cny,
                state,
                summary,
            };
            store.checkpoint(&delta).await?;
            // ADR-049：turn 已落库（checkpoint）成功之后，删除当前单 turn 未落盘事件流。
            // "先落库、后清流"保证不丢未落库增量；RedisStreamSink 覆盖此回调，
            // NoopSink（纯内存模式）为默认空实现。
            self.event_sink.clear_current_turn().await?;
        }
        Ok(())
    }

    /// 仅当 finish 轮无正文时，把 summary 物化为一条独立的 assistant text 消息（ADR-027 决策 2 兜底）
    ///
    /// - 仅「无正文兜底」路径调用（有正文时 summary 已拼入最终输出，不物化、不发事件）
    /// - `summary` 经 `OutputTruncator` 截断（对齐工具输出截断策略，ADR-027 负面后果第 3 条），
    ///   截断产物文本与后续 TEXT_MESSAGE 事件载荷同源（事件/落库一份文本）
    /// - 坐标为 finish 轮坐标 `(batch, turn)`，与 finish 轮 assistant(tool_use) / tool_result 同坐标
    /// - 返回 `(消息, 截断文本)`——截断文本供 `emit_text_message` 复用，避免截断重复计算
    fn materialize_finish_summary(
        &self,
        summary: &str,
        workspace: &std::path::Path,
        batch: usize,
        turn: usize,
    ) -> anyhow::Result<(Message, String)> {
        // 截断：超阈值落盘 + 占位符；未超限原样返回（复用既有 OutputTruncator，不新造截断逻辑）
        let truncated = self.output_truncator.truncate("finish", summary, workspace);
        let msg = Message::assistant_text(truncated.text.clone()).with_coord(batch as i32, turn as i32);
        Ok((msg, truncated.text))
    }

    /// 发布一条完整文本消息的 TEXT_MESSAGE_START → CONTENT → END 事件序列
    ///
    /// - 分配独立 message_id（UUID），返回该 id（供调用方关联，当前无 DB 关联，对齐 Provider 行为）
    /// - 经 `self.emit_event` 发布（复用 provider::emit_event 的重试策略：Start/End 关键事件重试、Delta 不重试）
    /// - 供 finish 物化等「非 Provider 流式产出」的完整文本事件发布复用（Provider 流式路径不受影响）
    async fn emit_text_message(&self, text: &str) -> String {
        let message_id = Uuid::new_v4().to_string();
        self.emit_event(AgentStreamEvent::TextStart {
            message_id: message_id.clone(),
            meta: None,
        })
        .await;
        self.emit_event(AgentStreamEvent::TextDelta {
            message_id: message_id.clone(),
            delta: text.to_string(),
        })
        .await;
        self.emit_event(AgentStreamEvent::TextEnd {
            message_id: message_id.clone(),
            whole: Some(text.to_string()),
        })
        .await;
        message_id
    }

    /// 迭代式递归扫描 workspace（排除 `.agents` 与 `uploads` 目录），返回白名单文件清单（按相对路径排序）
    ///
    /// - 跳过 `.agents/`：绑定技能沙箱等系统文件不计入产物（ADR-028 决策 5 修订）
    /// - 跳过 `uploads/`：用户经 POST /upload 上传的输入材料，非 agent 产物（ADR-053）
    /// - 仅收集 [`is_allowed_display_artifact_extension`] 白名单类型文件（展示侧：排除 ts/tsx/js/py/pyc 脚本类，ADR-044）
    /// - 不存在的目录 / 无权限目录静默跳过（不阻断 batch 收口）
    /// - 用显式栈迭代（避免 async 递归的 Box 未来），结果排序保证遍历顺序确定（测试可断言）
    async fn collect_artifact_files(root: &std::path::Path) -> Vec<String> {
        use crate::shared::policy::artifact::is_allowed_display_artifact_extension;
        let mut out = Vec::new();
        let mut stack: Vec<std::path::PathBuf> = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let mut entries = match tokio::fs::read_dir(&dir).await {
                Ok(e) => e,
                Err(_) => continue, // 目录不存在 / 无权限 → 静默跳过，不阻断 batch
            };
            while let Ok(Some(entry)) = entries.next_entry().await {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                // 跳过 .agents 内部（绑定技能沙箱等系统文件不计产物）
                if name == ".agents" {
                    continue;
                }
                // 跳过 uploads/（用户经 POST /upload 上传的输入材料，非 agent 产物，ADR-053）
                if name == "uploads" {
                    continue;
                }
                let path = entry.path();
                let meta = match entry.metadata().await {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                if meta.is_dir() {
                    stack.push(path);
                } else if meta.is_file() {
                    if let Ok(rel) = path.strip_prefix(root) {
                        let rel = rel.to_string_lossy().into_owned();
                        if is_allowed_display_artifact_extension(&rel) {
                            out.push(rel);
                        }
                    }
                }
            }
        }
        out.sort();
        out
    }

    async fn run_artifact_walker(&self, session: &mut Session) -> anyhow::Result<()> {
        use crate::shared::schema::artifact::{
            file_suffix, format_file_size, ARTIFACT_EVENT_SOURCE, ARTIFACT_EVENT_TYPE,
            ARTIFACT_EVENT_UPDATED_TYPE,
        };

        // 现有产物基线（对 conversation.artifacts 的内存镜像）+ 按其顺序合并
        let mut merged =
            self.artifact_state.lock().unwrap_or_else(|e| e.into_inner()).clone();

        // ① 扫描 → 比对 → 归类（新增 / 更新）
        let mut changes: Vec<ArtifactChange> = Vec::new();
        for rel in Self::collect_artifact_files(&session.workspace).await {
            let suffix = file_suffix(&rel);
            let size = match tokio::fs::metadata(session.workspace.join(&rel)).await {
                Ok(md) => format_file_size(md.len()),
                Err(_) => "0B".into(), // stat 失败回退 0B，不阻断
            };
            match merged.iter().position(|a| a.path == rel) {
                // 未登记 → 新增（首次）
                None => {
                    changes.push(ArtifactChange {
                        is_new: true,
                        path: rel.clone(),
                        suffix: suffix.clone(),
                        size: size.clone(),
                    });
                    merged.push(ConversationArtifact {
                        path: rel,
                        suffix,
                        size,
                    });
                }
                // 已登记 → size 变化则更新（覆盖），否则无变化跳过
                Some(idx) => {
                    if merged[idx].size != size {
                        changes.push(ArtifactChange {
                            is_new: false,
                            path: rel,
                            suffix: suffix.clone(),
                            size: size.clone(),
                        });
                        merged[idx] = ConversationArtifact {
                            path: merged[idx].path.clone(),
                            suffix,
                            size,
                        };
                    }
                }
            }
        }

        if changes.is_empty() {
            return Ok(());
        }

        let batch = session.budget.batch as i32;
        let turn = session.budget.turns.saturating_sub(1) as i32;

        // ② 每个变更文件：发一条 RAW 事件 + 一条 assistant artifact 消息（同一 (batch, turn) 坐标）
        let mut delta: Vec<(Message, Option<i32>, Option<i32>)> = Vec::new();
        for c in &changes {
            let event_type = if c.is_new {
                ARTIFACT_EVENT_TYPE
            } else {
                ARTIFACT_EVENT_UPDATED_TYPE
            };
            self.emit_event(AgentStreamEvent::Custom {
                source: ARTIFACT_EVENT_SOURCE.into(),
                event_type: event_type.into(),
                payload: serde_json::json!({
                    "path": c.path,
                    "suffix": c.suffix,
                    "size": c.size,
                }),
            })
            .await;

            let msg =
                Message::assistant_artifact(&c.path, &c.suffix, &c.size).with_coord(batch, turn);
            delta.push((msg.clone(), Some(batch), Some(turn)));
            session.append(msg);
        }

        // ③ 落库（持久化模式）：产物消息 + 会话 artifacts 全量覆盖，与 checkpoint 互不干扰
        if let Some(ref store) = self.store {
            store.persist_artifact_batch(&delta, &merged).await?;
        }

        // ④ 更新内存镜像，供后续 batch 继续比对
        *self.artifact_state.lock().unwrap_or_else(|e| e.into_inner()) = merged;
        Ok(())
    }

    /// 消费恢复决策并重放挂起调用（演进重构步骤 5）
    ///
    /// 在 `run()` 恢复阶段调用：`Waiting` 状态 + 决策表有未消费决策时，
    /// 按决策重放 / 注入挂起调用结果，再进入 step loop 继续。
    ///
    /// 部分恢复语义（plan 04 设计要点 2）：只有已提交决策的调用被解决，
    /// 其余保持挂起；返回 `true` 表示仍有挂起（调用方应直接返回 `Suspended`）。
    async fn consume_and_replay(&self, session: &mut Session) -> anyhow::Result<bool> {
        let store = self
            .store
            .as_ref()
            .context("consume_and_replay 仅在持久化模式调用")?;
        let decisions = store.load_pending_decisions().await?;
        if decisions.is_empty() {
            // 无决策 → 保持挂起（等待更多决策）
            return Ok(true);
        }

        // ask_user 恢复不触发 start_batch（ADR-006 修订 2026-08-11），replay 轮次 = 原 batch 内当前 turns 起
        let batch = session.budget.batch;
        let turn = session.budget.turns as i32;
        let mut ctx = session.tool_context();
        // skill 管理器注入（与 run_inner 的 dispatch 路径对齐，plan 08 决策 D3）
        ctx.skills = self.skills.clone();

        let mut messages: Vec<(Message, Option<i32>, Option<i32>)> = Vec::new();
        let mut execs: Vec<ToolExecRecord> = Vec::new();
        let mut remaining: Vec<SuspendedCall> = Vec::new();

        // 先克隆挂起清单，避免与 session.append 的可变借用冲突
        let suspended = session.suspended_calls.clone();
        for call in &suspended {
            match plan_replay(call, &decisions)? {
                Some(ResumePlan::Replay) => {
                    // 以原参数重新执行挂起工具（经 Hook 拦截 + 审计记录）
                    let tool_call = ToolCall {
                        id: call.tool_use_id.clone(),
                        name: call.tool_name.clone(),
                        args: call.args.clone(),
                    };
                    let (results, mut exec_recs) =
                        self.dispatch_tools(&[tool_call], &ctx, batch, turn as usize).await?;
                    if let Some(result) = results.into_iter().next() {
                        let msg = Message::tool_result(&result).with_coord(batch as i32, turn);
                        messages.push((msg.clone(), Some(batch as i32), Some(turn)));
                        session.append(msg);
                        execs.append(&mut exec_recs);
                    }
                }
                Some(ResumePlan::UseResult(value)) => {
                    let result = ToolResult::ok(&call.tool_use_id, value_to_text(value));
                    let msg = Message::tool_result(&result).with_coord(batch as i32, turn);
                    messages.push((msg.clone(), Some(batch as i32), Some(turn)));
                    session.append(msg);
                    execs.push(ToolExecRecord {
                        batch: batch as i32,
                        turn,
                        tool_name: call.tool_name.clone(),
                        tool_use_id: Some(call.tool_use_id.clone()),
                        args: call.args.clone(),
                        result_summary: result.content.clone(),
                        is_error: false,
                        denied_by_hook: Some("use_result".into()),
                        duration_ms: 0,
                    });
                }
                Some(ResumePlan::Cancel) => {
                    let result = ToolResult::error(&call.tool_use_id, "已取消");
                    let msg = Message::tool_result(&result).with_coord(batch as i32, turn);
                    messages.push((msg.clone(), Some(batch as i32), Some(turn)));
                    session.append(msg);
                    execs.push(ToolExecRecord {
                        batch: batch as i32,
                        turn,
                        tool_name: call.tool_name.clone(),
                        tool_use_id: Some(call.tool_use_id.clone()),
                        args: call.args.clone(),
                        result_summary: result.content.clone(),
                        is_error: true,
                        denied_by_hook: Some("cancel".into()),
                        duration_ms: 0,
                    });
                }
                None => {
                    // 未提交决策 → 保持挂起（部分恢复）
                    remaining.push(call.clone());
                }
            }
        }

        // 更新会话状态：全部解决 → Running；仍有挂起 → Waiting（部分恢复）
        let still_suspended = !remaining.is_empty();
        session.suspended_calls = remaining.clone();
        session.run_status = if still_suspended {
            RunStatus::Waiting
        } else {
            RunStatus::Running
        };

        // 落盘：replay 结果 + 新状态（唯一写入口 checkpoint）
        let state = if still_suspended {
            Some(serde_json::json!({ "suspended_calls": remaining }))
        } else {
            None
        };
        let status = if still_suspended { "waiting" } else { "running" };
        self.persist_step(session, messages, execs, Vec::new(), status, state, None)
            .await?;

        // 消费决策（软删）
        store.consume_decisions().await?;

        Ok(still_suspended)
    }

    /// 内层循环（不含最终状态更新，由 run() 统一处理）
    ///
    /// `seed_messages`：首轮 StepEnd checkpoint 预置消息（run() 注入的用户输入）。
    async fn run_inner(
        &self,
        session: &mut Session,
        mut seed_messages: Vec<(Message, Option<i32>, Option<i32>)>,
    ) -> anyhow::Result<LoopOutcome> {
        loop {
            let batch = session.budget.batch;
            let turn = session.budget.turns;

            // ── 更新 sink 的推理坐标（批次 + 轮次）──
            self.event_sink.set_coord(batch, turn);

            // ── 轮次级安全点（循环头，REASON 前；ADR-025 决策 2）──
            // 覆盖「工具执行期 / 轮间间隙」到达的停止；本轮尚未产生内容 → 空消息收口。
            // 首轮（seed_messages 尚未被取走）即停时，用户输入必须随 stopped checkpoint 落盘
            // （首轮即停时用户消息不能丢）；次轮起 seed_messages 已空，幂等无害。
            if self.cancel_requested() {
                let delta = std::mem::take(&mut seed_messages);
                self.persist_step(session, delta, Vec::new(), Vec::new(), "stopped", None, None).await?;
                return Ok(LoopOutcome::Stopped { partial: None });
            }

            // ── REASON ── LLM 推理（流式，含相位注入，演进重构步骤 6）──
            // 构造推理请求的可变视图：BeforeInference hooks 可修改 history / tools；
            // AfterInference hooks 可修改响应（如改为 EndTurn 触发终止）。
            let hook_ctx = HookContext {
                session_id: session.id.clone(),
                conversation_id: session.conversation_id,
                batch,
                turn,
            };
            let mut req = InferenceRequest {
                history: session.history.clone(),
                tools: self.registry.tool_specs(),
            };

            // ── 上下文组装（BeforeInference 相位，每轮刷新，ADR-002 决策 1/2）──
            // 记忆查询下沉 store（DB 模式）；纯内存模式无记忆注入（行为对齐，无分支降级）
            let injection = if let Some(ref store) = self.store {
                let bundle = store.load_memories(session.user_id, "user").await?;
                self.memory_injector.format(&bundle.cold, &bundle.warm)
            } else {
                MemoryInjection::default()
            };
            // 组装 system_prompt + 替换 system 消息 + 窗口裁剪（作用于 req 视图，不触碰 Session）
            // skill_section：已激活技能正文段（每轮刷新，plan 08 决策 D4）
            let skill_section = self
                .skills
                .as_ref()
                .map(|s| s.activated_section())
                .unwrap_or_default();
            self.context_builder
                .apply(session, &mut req, &injection, &skill_section);

            // 既有 hook 相位（仍可继续修改 req 视图，向后兼容）
            let _ = self.hooks.run_before_inference(&hook_ctx, &mut req).await;

            // ── AI 交互日志：请求侧（ADR-062，旁路观测）──
            // 记录本次推理的完整系统提示词与请求消息坐标列表（消息本体在
            // chat_messages 可查，日志只存坐标引用）。失败仅 warn 不阻断推理。
            if let Some(ref store) = self.store {
                let system_prompt = req
                    .history
                    .messages
                    .iter()
                    .filter(|m| matches!(m.role, MessageRole::System))
                    .flat_map(|m| m.content.iter())
                    .filter_map(|b| match b {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let coords: Vec<(MessageRole, Option<i32>, Option<i32>)> = req
                    .history
                    .messages
                    .iter()
                    .filter(|m| !matches!(m.role, MessageRole::System))
                    .map(|m| (m.role.clone(), m.batch, m.turn))
                    .collect();
                let mut entries = Vec::new();
                if !system_prompt.is_empty() {
                    entries.push(InteractionLogEntry::system_prompt(&system_prompt));
                }
                if !coords.is_empty() {
                    entries.push(InteractionLogEntry::request_messages(&coords));
                }
                if !entries.is_empty() {
                    store.save_interaction_logs(batch as i32, turn as i32, &entries).await;
                }
            }

            let mut response = match self
                .provider
                .chat_stream_cancellable(
                    &req.history,
                    &req.tools,
                    self.event_sink.as_ref(),
                    self.cancel_token().as_deref(), // chunk 级安全点（ADR-025 决策 2，Provider 实现）
                )
                .await
            {
                Ok(resp) => resp,
                Err(e) => {
                    // ── LLM 调用失败兜底（闭环保证）──
                    // 不再向上传播 Err —— loop 必须以 Failed 收口，
                    // 推送 StreamError 事件 + checkpoint 标记 failed。
                    let reason = format!("{e:#}");
                    tracing::error!(
                        error = %reason,
                        turn,
                        "LLM 调用失败，启动兜底闭环（Failed）"
                    );

                    // 0. AI 交互日志：失败原因（ADR-062，旁路观测）
                    if let Some(ref store) = self.store {
                        store
                            .save_interaction_logs(
                                batch as i32,
                                turn as i32,
                                &[InteractionLogEntry::error(&reason)],
                            )
                            .await;
                    }

                    // 1. 推送 StreamError 事件（前端可感知并展示错误）
                    self.emit_event(AgentStreamEvent::StreamError {
                        error: reason.clone(),
                    })
                    .await;

                    // 2. 已落盘的 delta_messages 先 checkpoint（保证审计完整性）
                    self.persist_step(
                        session,
                        std::mem::take(&mut seed_messages),
                        Vec::new(),
                        Vec::new(), // 本轮产物路径（LLM 失败兜底：无新产物登记）
                        "failed",
                        None,
                        None,
                    )
                    .await?;

                    // 3. 返回 Failed（run() 末尾会再做一次 failed checkpoint）
                    return Ok(LoopOutcome::Failed {
                        reason,
                        turns: session.budget.turns,
                        cost_cny: session.budget.cost_cny,
                        partial: None,
                    });
                }
            };

            self.hooks
                .run_after_inference(&hook_ctx, &mut response)
                .await
                .map_err(anyhow::Error::msg)?;

            // ── usage 计费记录（ADR-061 / ADR-063，旁路观测）──
            // 每次推理一行 usage 明细（token + 成本，关联 tenant/user/conversation/turn）。
            // 成本按 ADR-063 快照单价（元/M）落库计算（四舍五入 4 位小数），返回值供预算累计。
            // 取消路径无 usage 捕获（token = None），不产生行；落库失败仅 warn，
            // 不阻断推理闭环——计费是旁路，不能让账本故障打断用户对话。
            let mut turn_cost = 0.0_f64;
            if let Some(ref store) = self.store {
                if response.prompt_tokens.is_some() || response.completion_tokens.is_some() {
                    match store
                        .save_usage(
                            batch as i32,
                            turn as i32,
                            &response.model,
                            response.prompt_tokens.unwrap_or(0) as i64,
                            response.completion_tokens.unwrap_or(0) as i64,
                        )
                        .await
                    {
                        Ok(c) => turn_cost = c,
                        Err(e) => tracing::warn!(
                            error = %format!("{e:#}"),
                            batch,
                            turn,
                            "usage 计费记录落库失败（不阻断推理）"
                        ),
                    }
                }
            }

            // ── AI 交互日志：响应侧（ADR-062，旁路观测）──
            // 思考 / 正文 / 工具调用各一条；取消路径的部分输出照常记录。
            if let Some(ref store) = self.store {
                let mut entries = Vec::new();
                if let Some(r) = response.reasoning.as_deref().filter(|s| !s.is_empty()) {
                    entries.push(InteractionLogEntry::reasoning(r, &response.model));
                }
                if let Some(t) = response.text.as_deref().filter(|s| !s.is_empty()) {
                    entries.push(InteractionLogEntry::text(t, &response.model));
                }
                for call in &response.tool_calls {
                    entries.push(InteractionLogEntry::tool_call(
                        &call.id,
                        &call.name,
                        &call.args,
                        &response.model,
                    ));
                }
                if !entries.is_empty() {
                    store.save_interaction_logs(batch as i32, turn as i32, &entries).await;
                }
            }

            // ── 推理后安全点（ADR-025 决策 2：chunk 级 break 的收口点，同轮即停）──
            // chunk 级检查（Provider 实现）在流式消费循环内 break 后返回部分响应；
            // 此处判定停止并收口，避免部分响应被当作正常响应进入决策逻辑（否则会误走 Completed 路径）。
            if self.cancel_requested() {
                // 本轮已产生的内容照常按消息格式落盘（ADR-025 决策 3）：
                // - 用户输入（seed_messages）与部分文本/推理落盘
                // - 不产生空消息：无内容时 delta 为空（MUST，ADR-025 负面后果）
                // - 部分工具调用已由 provider 丢弃（不落盘，防 tool_use/tool_result 配对断裂）
                let mut delta = std::mem::take(&mut seed_messages);
                let has_content = response.text.as_deref().is_some_and(|s| !s.is_empty())
                    || response.reasoning.as_deref().is_some_and(|s| !s.is_empty())
                    || !response.tool_calls.is_empty();
                if has_content {
                    // 组装消息：**禁止**用 `response.to_message()`——该方法仅在
                    // `stop_reason == EndTurn` 时携带文本；取消响应（`Other("cancelled")`
                    // 且 `tool_calls` 已丢弃为空）经 `to_message()` 会产出**空 content**
                    // 消息，直接违反「不产生空消息、不破坏 content 结构」MUST。
                    // 改为按部分输出手工组装：`content = [Reasoning?] + [Text?]`，无 ToolUse 块。
                    let mut content = Vec::new();
                    if let Some(r) = response.reasoning.as_deref().filter(|s| !s.is_empty()) {
                        content.push(ContentBlock::Reasoning {
                            reasoning: r.to_string(),
                        });
                    }
                    if let Some(t) = response.text.as_deref().filter(|s| !s.is_empty()) {
                        content.push(ContentBlock::Text { text: t.to_string() });
                    }
                    let msg = Message {
                        role: MessageRole::Assistant,
                        content,
                        batch: Some(batch as i32),
                        turn: Some(turn as i32),
                    };
                    session.append(msg.clone());
                    delta.push((msg, Some(batch as i32), Some(turn as i32)));
                }
                // turn 计数照常递增（计划 06 设计要点 4：停止收口不依赖成本——
                // 成本 0 但 turn 计数不跳过，会话级 total_turns 不因停止而漏记）
                session.consume_turn(0.0);
                self.persist_step(session, delta, Vec::new(), Vec::new(), "stopped", None, None).await?;
                return Ok(LoopOutcome::Stopped {
                    partial: response.text,
                });
            }

            let assistant_msg = response.to_message().with_coord(batch as i32, turn as i32);

            // ── 空响应防御 ──
            // 模型返回 ToolUse 但无工具调用（capture 异常 / 模型异常），或文本与工具
            // 调用均为空时，不产生消息（避免空消息污染上下文与落盘），直接终止本轮。
            // 否则模型会反复“空转”并无限循环（历史 BUG：数据库大量空 [] 消息）。
            if response.tool_calls.is_empty()
                && response.text.as_deref().unwrap_or("").is_empty()
            {
                tracing::warn!(
                    stop_reason = ?response.stop_reason,
                    "模型返回空响应（无文本无工具调用），提前终止本轮"
                );
                session.consume_turn(turn_cost);
                return Ok(LoopOutcome::Completed { text: String::new() });
            }

            // ── 本轮待持久化集合（StepEnd 统一 checkpoint，唯一写入口）──
            // seed_messages 只用于首轮（用户输入），take 后后续轮次为空
            let mut delta_messages: Vec<(Message, Option<i32>, Option<i32>)> =
                std::mem::take(&mut seed_messages);
            let mut delta_execs: Vec<ToolExecRecord> = Vec::new();
            // 本轮产物已不再在此即时登记——统一由 batch 末 workspace walker 扫描派发
            // （ADR-028 决策 5 修订，解耦 write_file 绑定）。
            delta_messages.push((assistant_msg.clone(), Some(batch as i32), Some(turn as i32)));

            session.append(assistant_msg);
            session.consume_turn(turn_cost);

            // ── 终止判断 ──

            // EndTurn：正常完成
            if response.stop_reason == StopReason::EndTurn {
                self.persist_step(
                    session,
                    delta_messages,
                    delta_execs,
                    Vec::new(),
                    "running",
                    None,
                    None,
                )
                .await?;
                return Ok(LoopOutcome::Completed {
                    text: response.text.unwrap_or_default(),
                });
            }

            // 预算耗尽
            if session.is_budget_exhausted() {
                self.persist_step(
                    session,
                    delta_messages,
                    delta_execs,
                    Vec::new(),
                    "running",
                    None,
                    None,
                )
                .await?;
                return Ok(LoopOutcome::BudgetExhausted {
                    turns: session.budget.turns,
                    cost_cny: session.budget.cost_cny,
                    partial: response.text,
                });
            }

            // 非 ToolUse 非 EndTurn（如 MaxTokens）→ 视为完成
            if response.stop_reason != StopReason::ToolUse {
                self.persist_step(
                    session,
                    delta_messages,
                    delta_execs,
                    Vec::new(),
                    "running",
                    None,
                    None,
                )
                .await?;
                return Ok(LoopOutcome::Completed {
                    text: response.text.unwrap_or_default(),
                });
            }

            // ── PLAN + DISPATCH + FEEDBACK ──
            let mut ctx = session.tool_context();
            // skill 管理器注入（activate_skill 工具需要；决策 D3，Session 默认 None）
            ctx.skills = self.skills.clone();
            let (tool_results, execs) =
                self.dispatch_tools(&response.tool_calls, &ctx, batch, turn).await?;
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

                // ⚠️ 挂起批次边界：waiting checkpoint 落库（产物已不再即时登记——
                // 解耦 write_file 绑定后，产物统一由 batch 末 walker 扫描；挂起批次不扫描）。

                self.persist_step(
                    session,
                    delta_messages,
                    delta_execs,
                    Vec::new(),
                    "waiting",
                    Some(serde_json::json!({ "suspended_calls": suspended_calls })),
                    None,
                )
                .await?;
                return Ok(LoopOutcome::Suspended { text, suspended_calls });
            }

            // ── FEEDBACK ── 工具结果注入上下文（截断在注入前统一处理，StepEnd 组装期）
            for result in &tool_results {
                // 工具名按 tool_use_id 从本轮调用清单关联（ToolResult 不携带名称）
                let tool_name = response
                    .tool_calls
                    .iter()
                    .find(|c| c.id == result.tool_use_id)
                    .map(|c| c.name.as_str())
                    .unwrap_or("tool");
                // 截断：超阈值落盘 + 占位符；未超限原样返回（含降级路径，不阻断 loop）
                let truncated = self
                    .output_truncator
                    .truncate(tool_name, &result.content, &session.workspace);

                // P2-02: 发布 TOOL_CALL_RESULT（截断后文本）
                self.emit_event(AgentStreamEvent::ToolResult {
                    tool_call_id: result.tool_use_id.clone(),
                    content: truncated.text.clone(),
                    is_error: result.is_error,
                })
                .await;

                // 用截断后文本构造 tool_result 消息，并标记所属坐标（窗口裁剪依据）
                let msg_text = truncated.text.clone();
                let msg = Message::tool_result_with_content(
                    &result.tool_use_id,
                    truncated.text,
                    result.is_error,
                )
                .with_coord(batch as i32, turn as i32);

                delta_messages.push((msg.clone(), Some(batch as i32), Some(turn as i32)));
                session.append(msg);

                // AI 交互日志：工具返回（ADR-062，旁路观测；截断后文本即注入上下文的实际内容）
                if let Some(ref store) = self.store {
                    store
                        .save_interaction_logs(
                            batch as i32,
                            turn as i32,
                            &[InteractionLogEntry::tool_result(
                                &result.tool_use_id,
                                &msg_text,
                                result.is_error,
                            )],
                        )
                        .await;
                }
            }

            // ── 终止工具检查（ADR-027：落库 + 物化）──
            // finish 等终止工具触发后：先物化 summary 为独立 assistant text 消息并发布
            // TEXT_MESSAGE 三段式事件，再补一次 StepEnd checkpoint 全量落库（finish 轮
            // assistant + tool_result + 物化消息），最后返回 Completed（最终状态由 run() 末尾 checkpoint 落）。
            for call in &response.tool_calls {
                if let Some(tool) = self.registry.get(&call.name) {
                    if tool.is_terminal() {
                        let summary = tool_results
                            .iter()
                            .find(|r| r.tool_use_id == call.id)
                            .map(|r| r.content.clone())
                            .unwrap_or_default();
                        tracing::info!(tool = %call.name, "终止工具触发，循环结束");

                        // 带条件的豁免（仅终止类工具，如 finish）：
                        // - 物化消息只用于「无正文兜底」场景（ADR-027 原语义保留），此时发 TEXT_MESSAGE
                        //   + 成 assistant text 消息，保证 summary 有消息承载。
                        // - 有正文时正文已由 Provider 流式发布，不物化 summary、不发 TEXT_MESSAGE
                        //   （避免 summary 作为第二条消息重复出现）。
                        // - 最终输出（Completed.text）恒为拼接：正文 + "\n\n" + summary（无正文则直接 summary），
                        //   只发一次（Completed 仅返回给调用方，不在 run 内重发事件）。
                        let body_text = delta_messages
                            .iter()
                            .rev()
                            .filter(|(m, _, _)| matches!(m.role, MessageRole::Assistant))
                            .find_map(|(m, _, _)| {
                                m.content.iter().find_map(|b| match b {
                                    ContentBlock::Text { text } if !text.is_empty() => {
                                        Some(text.clone())
                                    }
                                    _ => None,
                                })
                            });

                        // 最终输出拼接：正文存在时加入 summary（以两个换行分隔），无正文则直接 summary
                        let final_text = match (&body_text, summary.is_empty()) {
                            (Some(body), false) => format!("{body}\n\n{summary}"),
                            (Some(body), true) => body.clone(),
                            (None, false) => summary.clone(),
                            (None, true) => String::new(),
                        };

                        // 无正文时才有兜底物化（summary 物化 + TEXT_MESSAGE 事件，ADR-027 决策 2/4）
                        if body_text.is_none() && !summary.is_empty() {
                            // 兜底：物化 summary 为独立 assistant text 消息
                            let (msg, truncated_text) = self
                                .materialize_finish_summary(&summary, &session.workspace, batch, turn)?;
                            // ADR-027 决策 3：物化消息走既有 TEXT_MESSAGE 三段式（独立 messageId，零新事件类型）
                            // 事件先发、消息后落（与 EndTurn 路径时序观感一致；persist_step 失败时前端也已见最终文本）
                            self.emit_text_message(&truncated_text).await;
                            delta_messages.push((msg.clone(), Some(batch as i32), Some(turn as i32)));
                            session.append(msg);
                        }

                        // StepEnd checkpoint：finish 轮 assistant + tool_result（+ 兜底物化消息）全量落库
                        // status = "running"（与 EndTurn 路径一致）；最终 "completed" 由 run_core 末尾 checkpoint 落
                        // finish 在压缩检查（见下）之前 return，不触发压缩，摘要恒为 None
                        self.persist_step(
                            session,
                            delta_messages,
                            delta_execs,
                            Vec::new(),
                            "running",
                            None,
                            None,
                        )
                        .await?;

                        return Ok(LoopOutcome::Completed { text: final_text });
                    }
                }
            }

            // ── 上下文压缩检查（每 turn 结束后）──
            // 预估 session.history token 数，超阈值时调 LLM 摘要压缩；
            // 返回是否本次发生了压缩（did_compact=true → 新摘要随当轮 checkpoint 落库）
            let did_compact = self.maybe_compact(session).await?;

            // ── StepEnd checkpoint（唯一写入口）──
            // 仅压缩当轮携带摘要草稿（summary ∈ CheckpointDelta.summary），非压缩轮传 None，
            // 不重复落旧摘要（session.compaction_summary 恢复来的旧值不在此落库）
            let summary_draft = if did_compact {
                session
                    .compaction_summary
                    .clone()
                    .map(|s| CompactionSummaryDraft { summary: s })
            } else {
                None
            };
            self.persist_step(
                session,
                delta_messages,
                delta_execs,
                Vec::new(),
                "running",
                None,
                summary_draft,
            )
            .await?;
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
    /// `batch` / `turn` 参数用于工具执行审计记录（ADR-006 二维坐标）。
    async fn dispatch_tools(
        &self,
        calls: &[ToolCall],
        ctx: &ToolContext,
        batch: usize,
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
            .map(|&call| {
                Self::execute_single_tool(&self.hooks, &self.registry, call, ctx, batch, turn)
            })
            .collect();
        pairs.extend(futures::future::join_all(ro_futures).await);

        // ── 有状态工具：串行执行 ──
        for &call in &stateful {
            let pair =
                Self::execute_single_tool(&self.hooks, &self.registry, call, ctx, batch, turn)
                    .await;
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
        batch: usize,
        turn: usize,
    ) -> (ToolResult, ToolExecRecord) {
        let hook_ctx = HookContext {
            session_id: ctx.session_id.clone(),
            conversation_id: ctx.conversation_id,
            batch: ctx.batch,
            turn: ctx.turn,
        };

        let start = std::time::Instant::now();

        // ── HOOK_PRE（阶段 1：ToolGate 裁决）──
        let (mut result, denied_by_hook) = match hooks.pre_tool_use(call, &hook_ctx).await {
            HookDecision::Allow => {
                let result = match registry.get(&call.name) {
                    Some(tool) => {
                        match ctx.skills.as_ref() {
                            Some(skills) => {
                                // allowed-tools 从严（设计文档决策 5）：已激活技能白名单校验
                                match skills.check_tool_allowed(&call.name, tool.read_only()) {
                                    Ok(()) => tool.call(call.args.clone(), ctx).await,
                                    Err(reason) => ToolResult::error(&call.id, reason),
                                }
                            }
                            None => tool.call(call.args.clone(), ctx).await,
                        }
                    }
                    None => ToolResult::error(&call.id, format!("未知工具：{}", call.name)),
                };
                (result, None)
            }
            HookDecision::Deny { reason } => {
                let result = ToolResult::error(&call.id, format!("工具被拦截：{reason}"));
                (result, Some("pre_tool_use"))
            }
            // 挂起信号（suspended=true）——联动步骤 4/5 挂起流程，不执行工具，
            // 由 run_inner 的挂起检测统一收集 suspended_calls 并持久化
            HookDecision::Suspend { reason } => {
                let result = ToolResult::suspend(&call.id, reason);
                (result, None)
            }
            // 跳过执行，直接使用给定结果（前端工具 / 决策回填）
            HookDecision::SetResult { content } => {
                let result = ToolResult::ok(&call.id, content);
                (result, None)
            }
            HookDecision::Modify { new_args } => {
                let result = match registry.get(&call.name) {
                    Some(tool) => {
                        match ctx.skills.as_ref() {
                            Some(skills) => {
                                // allowed-tools 从严（与 Allow 分支同规则）
                                match skills.check_tool_allowed(&call.name, tool.read_only()) {
                                    Ok(()) => tool.call(new_args, ctx).await,
                                    Err(reason) => ToolResult::error(&call.id, reason),
                                }
                            }
                            None => tool.call(new_args, ctx).await,
                        }
                    }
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
        // 低信任技能激活追加 trust 标记（plan 08 步骤 8：审计载荷区分来源信任级）
        let exec = ToolExecRecord {
            batch: batch as i32,
            turn: turn as i32,
            tool_name: call.name.clone(),
            tool_use_id: Some(call.id.clone()),
            args: crate::agent::external::skill::audit_marked_args(
                ctx.skills.as_ref(),
                &call.name,
                &call.args,
            ),
            result_summary: result.content.clone(),
            is_error: result.is_error,
            denied_by_hook: denied_by_hook.map(String::from),
            duration_ms,
        };

        (result, exec)
    }
}

// ════════════════════════════════════════════════════════════════
// 挂起恢复计划（演进重构步骤 5：纯逻辑，供 consume_and_replay 使用）
// ════════════════════════════════════════════════════════════════

/// 单个挂起调用的恢复计划
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ResumePlan {
    /// 以原参数重新执行挂起工具
    Replay,
    /// 用决策值作为工具结果注入
    UseResult(serde_json::Value),
    /// 注入取消错误结果
    Cancel,
}

/// 为挂起调用匹配决策并生成恢复计划（纯逻辑）
///
/// - 无匹配决策 → `Ok(None)`（保持挂起，部分恢复）
/// - `pass_to_tool` 本期未实现 → 明确报错（`agent-contract.md` §10，不静默降级）
pub(crate) fn plan_replay(
    call: &SuspendedCall,
    decisions: &[ResumeDecision],
) -> anyhow::Result<Option<ResumePlan>> {
    let decision = match decisions.iter().find(|d| d.tool_use_id == call.tool_use_id) {
        Some(d) => d,
        None => return Ok(None),
    };
    match decision.action {
        ResumeAction::Cancel => Ok(Some(ResumePlan::Cancel)),
        ResumeAction::Resume => match decision.mode {
            ResumeMode::Replay => Ok(Some(ResumePlan::Replay)),
            ResumeMode::UseResult => Ok(Some(ResumePlan::UseResult(
                decision.value.clone().unwrap_or(serde_json::Value::Null),
            ))),
            ResumeMode::PassToTool => anyhow::bail!(
                "resume 模式 pass_to_tool 未支持（tool_use_id={}）",
                call.tool_use_id
            ),
        },
    }
}

/// 决策值转文本：字符串原样返回，其他类型 JSON 序列化
fn value_to_text(v: serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    }
}

/// 判断用户输入是否已随 POST /chat 即时落盘并被 checkpoint 恢复进历史（ADR-048）
///
/// 持久化模式下，`load_checkpoint` 会把 DB 已落盘的消息并入 `session.history`——
/// 若历史末条 user 消息已由 POST /chat 以**当前 batch** 即时落盘（ADR-048），
/// 调用方应跳过 append / seed，避免重复写入。未落盘（直接调 `run()` 的非 POST 路径，
/// 如测试 / 未来入口）返回 `false`，由调用方按旧行为兜底落盘。
///
/// 按 **batch 坐标**而非文本相等判定：POST /chat 落库坐标 batch = 快照.batch + 1，
/// 与 `start_batch()` 后当前 batch 一致；而 `effective_input` 是补齐文件路径提示后的
/// 拼接文本（ADR-053），与历史原样文本必然不相等，文本匹配会误判失配导致重复追加。
fn user_input_in_history(session: &Session, _effective_input: &str) -> bool {
    let current_batch = session.budget.batch as i32;
    session
        .history
        .messages
        .iter()
        .rev()
        .find(|m| matches!(m.role, MessageRole::User))
        .is_some_and(|m| m.batch == Some(current_batch))
}
