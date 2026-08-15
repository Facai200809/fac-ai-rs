# 步骤 6：Provider chunk 级取消检查点

> 文件：`src/agent/provider/core.rs`（GenaiProvider 实现）、`src/agent/provider/trait.rs`（复用步骤 5 默认方法，覆盖实现归本步骤）
> 依赖：[步骤 5](./05-loop-engine-stop.md)（`chat_stream_cancellable` 调用点 / 推理后安全点）

---

## 目标

实现 ADR-025 决策 2 的 chunk 级安全点：GenaiProvider 的流式消费循环内每 chunk 检查取消令牌，置位时提前 break 并**完整组装部分输出**（不产生空消息、不破坏 content 结构——负面后果第 3 条的 MUST），返回带 `Other("cancelled")` 停止原因的部分 `ProviderResponse`，供 run_inner 推理后安全点收口（步骤 5）。

---

## 模块结构

```
src/agent/provider/
├── trait.rs       ← 扩展：chat_stream_cancellable 默认方法（步骤 5 已定义）
├── core.rs        ← 扩展：GenaiProvider 覆盖 chat_stream_cancellable → do_chat_stream_cancellable
└── mod.rs         ← 复用（零改动）
```

---

## 核心定义

```rust
// src/agent/provider/core.rs

impl LlmProvider for GenaiProvider {
    // ... 既有 chat / chat_stream ...

    /// 覆盖：带取消检查点的流式推理（chunk 级安全点，ADR-025）
    async fn chat_stream_cancellable(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
        cancel: Option<&AtomicBool>,
    ) -> anyhow::Result<ProviderResponse> {
        self.do_chat_stream_cancellable(history, tools, sink, cancel).await
    }
}

impl GenaiProvider {
    /// 流式推理（含 chunk 级取消检查）——do_chat_stream 的扩展版
    ///
    /// 与 do_chat_stream 差异：
    /// 1. while 循环头检查取消令牌：置位 → break（提前结束流式消费）
    /// 2. break 时用**自行累积**的部分文本/推理组装 ProviderResponse
    ///    （genai 的 capture 聚合在 StreamEnd 才有值，break 前拿不到）
    /// 3. 部分工具调用丢弃（不完整 = 不成立，防 tool_use/tool_result 配对断裂）
    /// 4. 为已开启的消息组补发 End 事件（TextEnd / ReasonEnd），wire 闭合
    /// 5. 返回 stop_reason = Other("cancelled")——run_inner 依令牌判定停止，
    ///    该 stop_reason 仅作日志/断言标识
    async fn do_chat_stream_cancellable(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
        cancel: Option<&AtomicBool>,
    ) -> anyhow::Result<ProviderResponse> {
        // 1. 转换 + 构造 ChatOptions（复用既有，capture 全开）
        // 2. 发起流式请求，chat_stream = resp.stream
        // 3. StreamStart（既有）
        // 4. 状态跟踪 + 【新增】部分内容累积器：
        //    let mut partial_text = String::new();      // 文本 chunk 累积
        //    let mut partial_reasoning = String::new(); // 推理 chunk 累积
        //    // 工具调用：沿用 tool_args_sent（仅用于增量发送）；不累积部分工具调用
        // 5. while let Some(result) = chat_stream.next().await {
        //      // ── chunk 级安全点（ADR-025 决策 2）──
        //      if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        //          break;  // 秒级中断：流式消费提前结束
        //      }
        //      match result? { ... 既有事件翻译 ... }
        //      // Chunk 分支追加：partial_text.push_str(chunk.content)
        //      // ReasoningChunk 分支追加：partial_reasoning.push_str(chunk.content)
        //    }
        // 6. break 判定：
        //    if cancel 置位（且未收到 End）→ 部分输出组装路径：
        //      a. 为已开启的消息组补发 End：text_message_id → TextEnd{whole: partial_text}；
        //         reason_message_id → ReasonEnd；tool 组不补 End（部分工具调用丢弃，wire 上
        //         悬空 TOOL_CALL_START/ARGS 属取消的固有形态，前端按取消态处理）
        //      b. ProviderResponse {
        //             stop_reason: StopReason::Other("cancelled".into()),
        //             text: 非空时 Some(partial_text) 否则 None,
        //             tool_calls: vec![],   // 部分工具调用一律丢弃
        //             cost_usd: 0.0,        // 无 End → 无 usage 捕获（已知限制，见设计要点 4）
        //             reasoning: 非空时 Some(partial_reasoning) 否则 None,
        //         }
        //    else → 既有完整路径（从 StreamEnd 聚合，原样保留）
        ...
    }
}
```

---

## 调用关系

```
run_inner（步骤 5）
   │  chat_stream_cancellable(history, tools, sink, token)
   ▼
GenaiProvider.do_chat_stream_cancellable
   │  每 chunk：cancel.load(Relaxed) ──置位──► break（秒级中断）
   │  部分文本/推理累积（partial_text / partial_reasoning）
   ├─► break 后：补发 TextEnd/ReasonEnd → 组装部分 ProviderResponse（Other("cancelled")）
   │              （部分工具调用丢弃；cost = 0）
   ▼
run_inner 推理后安全点（令牌判定）→ 部分内容落盘 + persist_step("stopped") → LoopOutcome::Stopped
```

---

## 设计要点

1. **chunk 级检查只读令牌、零 Redis 往返**：流式消费循环每 chunk 执行一次 `AtomicBool::load`（纳秒级），令牌由 watcher（步骤 4，500ms 间隔）置位——「秒级中断」目标由轮询间隔保证，与 chunk 频率解耦。若在循环内直查 Redis，一次推理的千级 chunk 会产生千级 GET，得不偿失（决策 2 注：注入机制归实现计划）。
2. **部分输出必须自行累积而非依赖 genai capture**：genai 的 `capture_content` / `capture_tool_calls` 聚合值挂在 `StreamEnd` 事件上，break 前不存在；若不自行累积，break 后将拿不到任何已产出的内容（部分输出丢失，违反决策 3「已产生的内容照常落盘」）。累积器只追加、不回滚，break 时即最终值。
3. **部分工具调用丢弃而非落盘（配对完整性红线）**：半途 break 时 `tool_args_sent` 中的工具调用参数不完整，若组装为 `ToolUse` 消息落盘，将产生**悬空 tool_use（无对应 tool_result）**——历史教训（窗口裁剪按 turn 截断导致 tool_call/tool_result 配对断裂、LLM API 400）明确此结构不可破坏。故 `response.tool_calls = vec![]`，run_inner 的 `has_content` 判定自然跳过空内容，不产生空消息（ADR-025 负面后果 MUST）。wire 上已发送的 `TOOL_CALL_START/ARGS` 保持悬空是取消的固有形态，前端按取消态处理（不补 `TOOL_CALL_END` 以免伪造成完整调用）。
4. **成本不计为已知限制**：break 前无 `StreamEnd` → 无 usage → `cost_usd = 0.0`。取消的 run 成本低估（实际已消耗部分 token）——如实记录为已知限制（ADR-025 未要求成本精确性，预算上限兜底仍在下一 run 生效）；`session.consume_turn(0.0)` 后 turn 计数照常递增（停止收口不依赖成本）。
5. **`Other("cancelled")` 而非新增 `StopReason` 变体**：停止的**判定权在 run_inner 的令牌检查**（步骤 5），`stop_reason` 仅是部分响应的标识性载荷，不参与决策逻辑——新增枚举变体属无效改动。选择 `Other` 携带 `"cancelled"` 字符串，向后兼容（Match 穷尽性不受影响，Mock Provider 零改动）。
6. **End 事件补发策略**：文本/推理组补发 `TextEnd`/`ReasonEnd`（wire 上闭合已开启的生命周期组，前端状态机不悬空）；`TextEnd.whole` 携带累积的部分文本（与既有 `TextEnd` 语义一致）。工具组不补 End——理由见设计要点 3。此策略与「DB 侧丢弃部分工具调用」一致：wire 可见部分输出（取消天然如此），DB 只留结构完整内容。
7. **默认方法保护既有实现**：`chat_stream_cancellable` 的默认实现退化为 `chat_stream`——Mock Provider（测试）与不支持流式的 Provider 零改动；仅 GenaiProvider 覆盖。LoopEngine 统一调用 cancellable 版本（`cancel_token().as_deref()` 传 None 时走默认退化），单调用点、无双分支。
8. **复用优先**：流式状态机（message_id 分配 / tool_args_sent 增量提取 / capture 选项）全部复用 `do_chat_stream` 既有逻辑，仅追加「令牌检查 + 累积器 + break 分支」；`emit_event`（含 retry 策略）复用 `provider::core::emit_event`，不重复实现事件发布。
