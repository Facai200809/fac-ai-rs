# 步骤 3：StreamEventSink trait + chat_stream 接口

> 文件：`src/agent/provider/trait.rs`
> 依赖：无

---

## 目标

在 `LlmProvider` trait 上新增 `chat_stream` 方法，并定义 `StreamEventSink` trait 作为流式事件的输出接口。此步骤只定义接口契约，不写实现（实现是步骤 4 的工作）。

---

## 模块结构

```
src/agent/provider/
├── mod.rs        ← re-export 新类型（StreamEventSink / NoopSink）
├── trait.rs      ← LlmProvider +chat_stream + StreamEventSink trait（本步骤修改）
└── (其他文件不变)
```

---

## 核心定义

### StreamEventSink trait

```rust
use crate::shared::schema::stream::AgentStreamEvent;

/// 流式事件输出接口——Provider 在消费 LLM 流式响应时调用它发布事件
///
/// 实现方负责：
/// 1. 维护传输元信息（conversation_id / session_id / turn / sequence）
/// 2. 将 AgentStreamEvent 包装为 StreamEventEnvelope 并发布到目标通道
///
/// # 两种实现
/// - [`RedisStreamSink`](./stream_sink.rs)：发布到 redis pub/sub（生产环境）
/// - [`NoopSink`](./stream_sink.rs)：丢弃所有事件（测试 / 纯内存模式）
///
/// turn 由 LoopEngine 在每轮推理前通过 `set_turn()` 更新。
#[async_trait::async_trait]
pub trait StreamEventSink: Send + Sync {
    /// 发布一个流式事件
    ///
    /// 实现方应将 event 包装为 StreamEventEnvelope（补充元信息）后发布。
    /// 发布失败不应 panic——返回 Err 让 Provider 决定是否中断（通常仅 warn）。
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()>;

    /// 更新当前轮次（LoopEngine 每轮推理前调用）
    ///
    /// 默认空实现——NoopSink 不需要维护状态。
    fn set_turn(&self, _turn: usize) {}
}
```

### LlmProvider trait 扩展

```rust
/// LLM Provider 统一接口
///
/// LoopEngine 面向此 trait 编程，不绑定 genai 或任何特定 provider。
#[async_trait::async_trait]
pub trait LlmProvider: Send + Sync {
    // ── 原有方法（保留）──

    /// 执行一次推理（非流式，完整返回）
    async fn chat(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
    ) -> anyhow::Result<ProviderResponse>;

    // ── 新增方法 ──

    /// 执行一次流式推理
    ///
    /// 行为与 `chat()` 完全一致——返回完整的 [`ProviderResponse`]——
    /// 区别在于消费流式 chunk 时通过 `sink` 发布事件：
    ///
    /// 1. 调用 LLM 的流式 API（如 genai `exec_chat_stream`）
    /// 2. 每收到 chunk → 转换为 [`AgentStreamEvent`] → `sink.emit(event)`
    /// 3. 流结束后聚合所有 chunk 为完整的 [`ProviderResponse`] 返回
    ///
    /// `sink` 由 LoopEngine 传入（持有 conversation_id / session_id 等元信息）。
    ///
    /// # 默认实现
    /// 调用 `chat()`，不发布任何事件——用于不支持流式的 Provider 或测试 Mock。
    async fn chat_stream(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
    ) -> anyhow::Result<ProviderResponse> {
        // 默认实现：退化为非流式
        let _ = sink; // 抑制 unused 警告
        self.chat(history, tools).await
    }
}
```

---

## 调用关系

```
LoopEngine::run_inner
  │ sink.set_turn(turn)
  │ provider.chat_stream(history, tools, sink.as_ref())
  ▼
LlmProvider::chat_stream
  │ (GenaiProvider 覆盖此方法)
  │   exec_chat_stream → while let Some(event) = stream.next().await {
  │       match event {
  │           Chunk(text)  => sink.emit(TextDelta { delta: text }),
  │           ToolCallChunk(tc) => sink.emit(ToolDelta { ... }),
  │           End(stream_end)  => 聚合 ProviderResponse
  │       }
  │   }
  ▼
返回 ProviderResponse → LoopEngine 继续（与 chat() 完全一致）
```

---

## 设计要点

1. **为什么 chat_stream 有默认实现而不是必须实现？**
   - 测试用的 MockProvider 只需实现 `chat()`，自动获得 `chat_stream` 的默认退化行为
   - 未来新增 Provider 时，如果不支持流式，也无需额外编码
   - GenaiProvider 覆盖为真正的流式实现

2. **为什么 StreamEventSink 是独立 trait 而不是方法参数类型？**
   - Provider 只需知道「把 event 交给 sink」，不关心 sink 去哪（redis / 内存 / 终端）
   - 同一个 Provider 可以搭配不同 sink 运行（生产用 RedisStreamSink，测试用 NoopSink）
   - 这是从 demo.rs 中 `print_chat_stream` 的硬编码打印器中抽象出来的——换成可插拔的 sink

3. **set_turn 为什么是同步方法而非 async？**
   - `set_turn` 只是更新一个原子计数器，没有 IO，不需要 async
   - `#[async_trait]` 允许 trait 中混用 async 和同步方法，同步方法可以直接有默认实现

4. **emit 返回 Result 而不是 ()**
   - redis 发布可能失败（连接断开等），返回 Err 让 Provider 知道
   - Provider 对 emit 失败的处理策略：warn 日志但不中断（流式事件是 UX 优化，不应影响核心流程）
   - 这与 LoopEngine 中 hook 审计写入失败的容错策略一致

5. **chat_stream 与 chat 的关系**
   - chat_stream 不是 chat 的替代——chat 保留，供 demo / extra 等非 master-loop 场景使用
   - master loop 以后走 chat_stream，但 trait 保留 chat 确保向后兼容
   - chat_stream 的默认实现调用 chat，保证任何 Provider 都能工作
