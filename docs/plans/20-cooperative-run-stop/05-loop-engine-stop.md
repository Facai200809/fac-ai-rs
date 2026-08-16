# 步骤 5：LoopEngine 停止安全点与收口（核心汇聚点）

> 文件：`src/agent/loop_engine.rs`（扩展）、`src/agent/repl.rs`（AgentSession 装配 / watcher 接线）、`src/worker/mod.rs`（handle_outcome 扩展）、`src/agent/provider/trait.rs`（`chat_stream_cancellable` 扩展——仅默认方法，实现见步骤 6）
> 依赖：[步骤 4](./04-agent-run-cancel.md)（RunCancel / WatchGuard）

---

## 目标

在 LoopEngine 上落地 ADR-025 决策 2/3/5 的核心：`LoopOutcome::Stopped` 变体 + 三级安全点（入口原子 DEL / 轮头令牌 / 推理后令牌）+ 完整收口映射（部分内容落盘 → `status="stopped"` → `RUN_FINISHED { outcome: Success, stopReason: "stopped" }` → job `completed` → conversation `stopped`），并在 AgentSession 挂 watcher、worker 适配 outcome。

---

## 模块结构

```
src/agent/
├── loop_engine.rs         ← 扩展：LoopOutcome::Stopped + cancel 字段 + 三级安全点 + 收口映射
├── provider/trait.rs      ← 扩展：LlmProvider::chat_stream_cancellable（默认退化为 chat_stream）
├── repl.rs                ← 扩展：new_persistent 装配 RunCancel；chat/resume 挂 watcher
├── mod.rs                 ← 扩展：print_outcome 补 Stopped 分支（CLI mas agent run 输出，穷尽 match）
└── cancel.rs              ← 复用（步骤 4）
src/worker/
└── mod.rs                 ← 扩展：handle_outcome 增加 Stopped 分支
src/cli/
└── repl.rs                ← 扩展：handle_outcome 补 Stopped 分支（REPL 展示，穷尽 match）
```

---

## 核心定义

```rust
// src/agent/loop_engine.rs

/// 一次完整 loop 的结果（新增变体）
pub enum LoopOutcome {
    Completed { text: String },
    BudgetExhausted { turns: usize, cost_usd: f64, partial: Option<String> },
    Failed { reason: String, turns: usize, cost_usd: f64, partial: Option<String> },
    Suspended { text: String, suspended_calls: Vec<SuspendedCall> },
    /// 协作式停止（ADR-025）——用户经 /chat/stop 请求停止，run 在安全点收口
    ///
    /// 收口已含部分内容落盘（persist_step(status="stopped")）；job 由执行器标记 completed
    /// （停止是正常收口而非失败）。partial 为停止前已产出的部分文本（入口即停 / 轮头停为 None）。
    Stopped { partial: Option<String> },
}

pub struct LoopEngine {
    // ... 既有字段 ...
    /// 协作式停止协调器（持久化模式经 enable_cancel 注入；纯内存模式为 None）
    cancel: Option<Arc<crate::agent::cancel::RunCancel>>,
}

impl LoopEngine {
    /// 注入取消协调器（对齐 enable_mcp 模式；仅持久化模式调用）
    pub fn enable_cancel(&mut self, cancel: Arc<crate::agent::cancel::RunCancel>) { ... }

    /// 是否已请求停止（令牌检查；None → false）
    fn cancel_requested(&self) -> bool { ... }

    /// 取消令牌（供 provider.chat_stream_cancellable 传参；None → None）
    fn cancel_token(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> { ... }

    pub async fn run(&self, session: &mut Session, user_input: &str) -> anyhow::Result<LoopOutcome> {
        // ... 技能显式激活（既有） ...
        // ── INIT：checkpoint 恢复（既有）——入口即停的 stopped checkpoint 需保留既有 batch/turn 坐标 ──
        if let Some(ref store) = self.store {
            let restore = store.load_checkpoint(10_000).await?;
            session.restore_from_snapshot(restore);
        }

        // ── 入口安全点（决策 5：原子 DEL 判定 + 清除合一，pending/claimed 窗口闭合）──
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
                // 此刻 run 尚未产生任何副作用（无消息落盘 / 无 checkpoint / 无工具执行）
                self.emit_event(AgentStreamEvent::StreamStart).await;   // RUN_STARTED（分配 runId，流正常开启）
                self.emit_event(AgentStreamEvent::StreamEnd { stop_reason: "stopped".into() }).await; // RUN_FINISHED（Success + stopReason）
                // 用户输入随 stopped checkpoint 落盘（设计要点 6：首轮即停时用户消息不能丢），
                // 坐标对齐 run_core 的 seed_messages 约定：start_batch 后取 batch（用户消息 turn = None）；
                // resume（空输入）不追加用户消息（对齐 run_core 的 has_input 语义）。
                let mut delta: Vec<(Message, Option<i32>, Option<i32>)> = Vec::new();
                if !effective_input.is_empty() {
                    session.start_batch();
                    let user_msg = Message::user(effective_input.clone());
                    session.append(user_msg.clone());
                    delta.push((user_msg, Some(session.budget.batch as i32), None));
                }
                self.persist_step(session, delta, Vec::new(), "stopped", None).await?; // conversation/snapshot → stopped
                return Ok(LoopOutcome::Stopped { partial: None });
            }
        }

        // ── StreamStart（既有，正常路径）──
        self.emit_event(AgentStreamEvent::StreamStart).await;

        // ── run_core（闭环兜底既有）──
        let outcome = match self.run_core(session, &effective_input).await { ... };

        // ── 收口删除（决策 5 卫生性清理）──
        // 入口即停路径已由 GETDEL 消费删除；其余路径统一 DEL（幂等无害；失败仅 warn，TTL 兜底）
        if let Some(ref cancel) = self.cancel {
            if let Err(e) = cancel.cleanup().await {
                tracing::warn!(error = %e, "取消标志收口删除失败（TTL 兜底）");
            }
        }
        Ok(outcome)
    }
}
```

```rust
// run_core 的终态事件块（扩展 Stopped 分支）：
match &outcome {
    LoopOutcome::Failed { .. } => {}
    LoopOutcome::Suspended { suspended_calls, .. } => {
        // 既有：发 Suspended 事件 → RUN_FINISHED { outcome: Interrupt }
    }
    // 新增：停止 → RUN_FINISHED { outcome: Success, stopReason: "stopped" }
    LoopOutcome::Stopped { .. } => {
        self.emit_event(AgentStreamEvent::StreamEnd { stop_reason: "stopped".into() }).await;
    }
    _ => {
        self.emit_event(AgentStreamEvent::StreamEnd { stop_reason: "end_turn".into() }).await;
    }
}

// run_core 的最终状态落盘（Stopped 加入跳过集合——收口已由安全点 persist_step 完成，对齐 Suspended 模式）：
if let Some(ref store) = self.store {
    if !matches!(outcome, LoopOutcome::Suspended { .. } | LoopOutcome::Stopped { .. }) {
        let (status, batch, turns, total_turns, cost) = match &outcome {
            LoopOutcome::Completed { .. } => ("completed", ...),
            LoopOutcome::BudgetExhausted { .. } => ("budget_exhausted", ...),
            LoopOutcome::Failed { .. } => ("failed", ...),
            LoopOutcome::Suspended { .. } | LoopOutcome::Stopped { .. } => unreachable!("已在上方跳过"),
        };
        store.checkpoint(...).await?;
    }
}
```

```rust
// run_inner 的循环体（新增两级安全点）：

loop {
    let batch = session.budget.batch;
    let turn = session.budget.turns;
    self.event_sink.set_coord(batch, turn);

    // ── 轮次级安全点（循环头，REASON 前；决策 2）──
    // 覆盖「工具执行期 / 轮间间隙」到达的停止；本轮尚未产生内容 → 空消息收口。
    // 首轮（seed_messages 尚未被取走）即停时，用户输入必须随 stopped checkpoint 落盘
    // （设计要点 6：首轮即停时用户消息不能丢）；次轮起 seed_messages 已空，幂等无害。
    if self.cancel_requested() {
        let delta = std::mem::take(&mut seed_messages);
        self.persist_step(session, delta, Vec::new(), "stopped", None).await?;
        return Ok(LoopOutcome::Stopped { partial: None });
    }

    // ... 上下文组装 / hooks（既有） ...

    let mut response = match self
        .provider
        .chat_stream_cancellable(
            &req.history,
            &req.tools,
            self.event_sink.as_ref(),
            self.cancel_token().as_deref(),   // chunk 级安全点（步骤 6 实现）
        )
        .await
    { ... 既有 Failed 兜底 ... };

    self.hooks.run_after_inference(&hook_ctx, &mut response).await.map_err(anyhow::Error::msg)?;

    // ── 推理后安全点（chunk 级 break 的收口点，同轮即停）──
    // chunk 级检查（步骤 6）在流式消费循环内 break 后返回部分响应；此处判定停止并收口，
    // 避免部分响应被当作正常响应进入决策逻辑（否则会误走 Completed 路径）。
    if self.cancel_requested() {
        // 本轮已产生的内容照常按消息格式落盘（决策 3）：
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
            // 消息，直接违反「不产生空消息、不破坏 content 结构」MUST
            // （ADR-025 负面后果；`provider/trait.rs::to_message` 的 else 分支只组装 ToolUse）。
            // 改为按部分输出手工组装：`content = [Reasoning?] + [Text?]`，无 ToolUse 块。
            // （`ContentBlock` / `MessageRole` 需在 loop_engine.rs 补 import。）
            let mut content = Vec::new();
            if let Some(r) = response.reasoning.as_deref().filter(|s| !s.is_empty()) {
                content.push(ContentBlock::Reasoning { reasoning: r.to_string() });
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
        self.persist_step(session, delta, Vec::new(), "stopped", None).await?;
        return Ok(LoopOutcome::Stopped { partial: response.text });
    }

    let assistant_msg = response.to_message().with_coord(batch as i32, turn as i32);
    // ... 既有空响应防御 / 终止判断 / 工具调度 / StepEnd checkpoint ...
}
```

```rust
// src/agent/provider/trait.rs（新增默认方法，实现见步骤 6）
#[async_trait::async_trait]
pub trait LlmProvider: Send + Sync {
    // ... 既有 chat / chat_stream ...

    /// 带取消检查点的流式推理（ADR-025 决策 2 chunk 级安全点）
    ///
    /// `cancel` 为进程内取消令牌（RunCancel 提供）：流式消费循环内每 chunk 检查，
    /// 置位时提前 break 并返回部分输出（ProviderResponse）。默认实现退化为
    /// [`chat_stream`](Self::chat_stream)——不支持的 Provider / 测试 Mock 不受影响。
    async fn chat_stream_cancellable(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> anyhow::Result<ProviderResponse> {
        let _ = cancel;
        self.chat_stream(history, tools, sink).await
    }
}
```

```rust
// src/agent/repl.rs（AgentSession 扩展）

pub struct AgentSession {
    // ... 既有字段 ...
    /// 取消协调器（持久化模式装配；纯内存为 None）
    cancel: Option<Arc<crate::agent::cancel::RunCancel>>,
}

// new_persistent：sink 建池后装配
let redis_pool = crate::shared::redis::connector::create_pool(&cfg.redis)?;
let redis_sink = Arc::new(RedisStreamSink::new(redis_pool.clone(), conversation_id, session.id.clone()));
// ... artifact sink 包装（既有） ...
let mut engine = LoopEngine::new(...);
if cfg.agent.mcp_enable { engine.enable_mcp(cfg); }
engine.enable_cancel(Arc::new(crate::agent::cancel::RunCancel::new(redis_pool.clone(), conversation_id)));
// AgentSession { ..., cancel: Some(...) }  —— 纯内存模式为 None

// chat()：挂 watcher（run 全周期观察；RAII 随 run 结束中止）
pub async fn chat(&mut self, input: &str) -> anyhow::Result<LoopOutcome> {
    if let (Some(db), AgentMode::Persistent { conversation_id }) = (&self.db, self.mode) {
        let ctx = crate::agent::store::ConversationContext::new(db.clone(), conversation_id).await?;
        ctx.update_status("running", 0, 0.0).await?;
    }
    let _watch = self.cancel.as_ref().map(|c| c.spawn_watcher());
    self.engine.run(&mut self.session, input).await
}

// resume()：同样挂 watcher（决策 8：resume 与 run 统一处理）
pub async fn resume(&mut self, decisions: &[ResumeDecision]) -> anyhow::Result<LoopOutcome> {
    let _watch = self.cancel.as_ref().map(|c| c.spawn_watcher());
    self.engine.resume(&mut self.session, decisions).await
}
```

```rust
// src/worker/mod.rs（handle_outcome 新增分支）
fn handle_outcome(outcome: LoopOutcome) {
    match outcome {
        LoopOutcome::Completed { .. } => tracing::info!("loop 完成"),
        LoopOutcome::BudgetExhausted { .. } => { ... }
        LoopOutcome::Failed { .. } => { ... }
        LoopOutcome::Suspended { .. } => { ... }
        // 新增：停止是正常收口（job 由执行器统一标记 completed，见 execute_job）
        LoopOutcome::Stopped { .. } => tracing::info!("loop 被用户停止（协作式收口）"),
    }
}
```

---

## 调用关系

```
POST /chat/stop ──SET──► Redis 标志
   ▲                        │
   │                        ▼
   │              ┌── RunCancel ──────────────┐
   │              │  watcher(500ms) → 令牌置位 │
   │              └───────────┬───────────────┘
   ▼                          ▼
AgentSession::chat ──挂 watcher──► LoopEngine.run()
                                      │
   ┌──── 入口安全点：GETDEL ──命中────┼──── 未命中 ──► 正常 run_core
   │   RUN_STARTED + RUN_FINISHED    │                 │
   │   + checkpoint(stopped)         │    run_inner 循环
   │   → Stopped{None}               │      ├─ 轮头安全点（令牌）→ checkpoint(stopped) → Stopped
   ▼                                ▼      └─ chat_stream_cancellable（chunk 检查，步骤 6）
LoopOutcome::Stopped ──► worker execute_job：job completed          └─ 推理后安全点（令牌）
   │                          │                                        → 部分内容落盘 + checkpoint(stopped)
   └─► run() 末尾 cancel.cleanup()（DEL，卫生性）                        → Stopped{partial}
```

---

## 设计要点

1. **入口安全点放在 checkpoint 恢复之后、StreamStart 之前**：`persist_step(status="stopped")` 依赖 `session.budget`（batch/turn/总成本）——恢复之后执行保证 stopped checkpoint 保留会话既有坐标（多轮会话的 batch 连续性不因停止而破坏）；恢复仅是 DB 读（无写副作用），符合「run 尚未产生任何副作用」语义。入口即停对非空输入同样执行 `start_batch()`（坐标对齐 run_core 的 seed_messages 约定——本次输入占一个 batch，后续 run 从下一 batch 续接，与正常 run 的 batch 推进语义一致，见上方伪代码）。StreamStart 前收口保证 wire 上 `RUN_STARTED` → `RUN_FINISHED` 顺序完整（sink 需要 StreamStart 分配 runId 才能翻译 StreamEnd 为 RUN_FINISHED）。
2. **入口即停发 RUN_STARTED + RUN_FINISHED 而非裸 RUN_FINISHED**：现行 gateway SSE 桥以 `RUN_FINISHED`/`RUN_ERROR` 关闭流——不发任何终态会让前端 SSE 挂到 120s idle 超时误报 `RUN_ERROR`；发完整生命周期对前端是「run 被接受并被停止」的一致认知。ADR-026 落地后（GET /chat/stream 订阅）该事件序列同样正确，零改动。
3. **Stopped 收口走「安全点 persist_step + run_core 跳过最终 checkpoint」**（对齐 Suspended 既有模式）：决策 3 的「部分内容落盘 + persist_step(status='stopped')」是一次性事务（消息 + 快照 + 会话状态原子落盘），run_core 再补一次空 checkpoint 属冗余写；跳过保持「一轮收口一次写」。终态事件仍由 run_core 统一补发（`StreamEnd{stop_reason:"stopped"}` → sink 翻译为 `RUN_FINISHED { outcome: Success, stopReason: "stopped" }`，对齐 ADR-012 零私有扩展——官方 outcome 枚举不变，停止表达走既有 passthrough 字段）。
4. **入口消费失败 fail-open（Err 视为未命中）**：`consume_entry` 返回 Err（Redis 故障）时 `?` 会向上传播导致 run 失败——违背「Redis 故障时 run 不受影响继续」（ADR-025 负面后果）。故入口路径**不传播 Err**：`.await.unwrap_or(false)` 式 fail-open（或等价 match），仅 warn 日志。与 gateway 入队清除失败 fail-closed（步骤 2）刻意不对称——运行侧永不因 Redis 故障误杀，写入侧显式暴露。
5. **轮头与推理后两级安全点的分工**：轮头覆盖「工具执行期 / 轮间间隙」到达的停止（最长延迟 = 工具超时 + 轮询间隔），此时本轮尚无新内容（空消息收口）；推理后覆盖 chunk 级 break 的收口（部分响应不被误判为正常 Completed），并保证「检测到标志 → 本轮已产生的内容按消息格式落盘」（决策 3）。二者都查令牌（O(1) 无 Redis 往返），Redis 往返只发生在 watcher 与入口。
6. **部分输出不产生空消息、不破坏 content 结构（MUST）**：部分工具调用在 provider 层即被丢弃（步骤 6），故落盘消息不会含悬空 `ToolUse` 块——避免 tool_use/tool_result 配对断裂（对齐 compactor 废弃窗口裁剪的历史教训：配对断裂触发 LLM API 400）。**部分文本/推理的消息组装必须手工完成（`[Reasoning?] + [Text?]` 块），禁止 `response.to_message()`**——`to_message()` 仅在 `stop_reason == EndTurn` 时携带文本，取消响应的 `Other("cancelled")` 会令其产出空 content 消息（违反本 MUST，见上方伪代码注释）。用户输入（`seed_messages`）必须随 stopped checkpoint 落盘（首轮即停时用户消息不能丢）——**入口即停**（`effective_input` 构造 `Message::user`）与**轮头首轮即停**（`std::mem::take(&mut seed_messages)`）两处同样适用，非仅推理后路径。
7. **worker 无逻辑改动，仅 outcome 日志**：job 标记 `completed` 走既有 `execute_job` 成功分支——停止是正常收口（决策 3），无需新增 job 状态或失败分支；`handle_outcome` 仅补 Stopped 日志分支。conversation 状态由 agent 侧 checkpoint 置 `stopped`（决策 6：终态，后续 /chat 准入恢复走既有状态机校验，零新增逻辑）。
8. **复用优先**：`LoopOutcome::Stopped` 是既有枚举扩展（不建平行类型）；终态事件复用 `AgentStreamEvent::StreamEnd`（stop_reason 为自由字符串字段）；`chat_stream_cancellable` 以默认方法扩展 trait（既有实现 / 测试 Mock 零改动，仅 GenaiProvider 覆盖——步骤 6）；watcher 挂接复用 `WatchGuard` RAII（步骤 4），AgentSession 无需管理任务生命周期。
9. **CLI 路径不装配 cancel**（范围限定）：`build_persistent_engine`（CLI `mas agent` run_loop）不注入 RunCancel——停止是 HTTP 产品语义（/chat/stop），CLI 交互无停止入口；如后续需要可复用同一 `enable_cancel` 装配，零设计变更。
10. **LoopOutcome 穷尽匹配点全量更新（编译必须）**：新增 `Stopped` 变体后，除本步骤列出的 `worker/mod.rs::handle_outcome` 外，**`src/agent/mod.rs::print_outcome`（CLI `mas agent run` 输出）与 `src/cli/repl.rs::handle_outcome`（REPL 展示）同为穷尽 match，必须补 `Stopped` 分支**（展示「（已停止）{partial}」语义，可参考 BudgetExhausted 分支；CLI 不装配 cancel 仍会命中——Stopped 是枚举成员，编译期穷尽性检查不看装配），否则 `cargo build` 失败，违反步骤 8 验收方式第 1 条。步骤 5 模块结构清单同步补上这两个文件。
11. **resume 入口即停的决策残留（已知限制）**：resume job 的入口即停路径在 `run_core`（`consume_and_replay` / `consume_decisions`）之前提前返回——已写入 `agent_resume_decisions` 的决策未被消费（软删），会话置 `stopped` 后 `resume()` 因状态非 `waiting` 拒绝（既有校验），残留决策惰性存在、无实际危害（后续 run 的状态机不触碰该表）。不做额外清理，如实记录。
