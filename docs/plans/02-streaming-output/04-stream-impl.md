# 步骤 4：GenaiProvider 流式实现 + RedisStreamSink

> 文件：`src/agent/provider/stream_sink.rs`（新增）、`src/agent/provider/core.rs`（修改）
> 依赖：[步骤 1](./01-event-schema.md)（事件类型）、[步骤 2](./02-redis-publisher.md)（redis 发布）、[步骤 3](./03-provider-stream.md)（trait 定义）

---

## 目标

实现两个核心组件：

1. **RedisStreamSink**：`StreamEventSink` 的 redis 发布实现——接收事件、包装元信息、发布到 redis
2. **NoopSink**：`StreamEventSink` 的空实现——测试 / 纯内存模式使用
3. **GenaiProvider::chat_stream**：消费 genai `ChatStream`，翻译为 `AgentStreamEvent` 经 sink 发布，流结束后聚合为 `ProviderResponse`

---

## 模块结构

```
src/agent/provider/
├── mod.rs            ← 登记 pub mod stream_sink; + re-export
├── trait.rs          ← (步骤 3 已改) StreamEventSink + chat_stream 接口
├── core.rs           ← GenaiProvider::chat_stream 实现（本步骤修改）
└── stream_sink.rs    ← RedisStreamSink + NoopSink（本步骤新增）
```

---

## 核心定义

### RedisStreamSink

```rust
use std::sync::atomic::{AtomicU64, AtomicUsize};

use deadpool_redis::Pool;

use crate::agent::provider::StreamEventSink;
use crate::shared::models::base::now_millis;
use crate::shared::redis::publisher;
use crate::shared::schema::stream::{AgentStreamEvent, StreamEventEnvelope};

/// 基于 redis pub/sub 的流式事件 sink
///
/// 持有 redis 连接池和会话元信息，emit 时将事件包装为
/// [`StreamEventEnvelope`] 序列化后发布到 `agent:stream:{conversation_id}` channel。
///
/// # 内部状态（原子操作，线程安全）
/// - `turn`：当前推理轮次，由 LoopEngine 每轮更新
/// - `sequence`：事件序号，每次 emit 自动递增
pub struct RedisStreamSink {
    /// redis 连接池
    pool: Pool,
    /// 会话 ID（雪花 ID，用于 channel 路由）
    conversation_id: i64,
    /// 运行时 session ID（UUID）
    session_id: String,
    /// 当前轮次（原子更新）
    turn: AtomicUsize,
    /// 事件序号（原子递增）
    sequence: AtomicU64,
}

impl RedisStreamSink {
    /// 构造 sink
    ///
    /// turn 初始化为 0，LoopEngine 在每轮推理前调用 `set_turn()` 更新。
    pub fn new(pool: Pool, conversation_id: i64, session_id: String) -> Self {
        Self {
            pool,
            conversation_id,
            session_id,
            turn: AtomicUsize::new(0),
            sequence: AtomicU64::new(0),
        }
    }
}

#[async_trait::async_trait]
impl StreamEventSink for RedisStreamSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        // 1. 读取并递增 sequence
        let seq = self.sequence.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // 2. 读取当前 turn
        let turn = self.turn.load(std::sync::atomic::Ordering::Relaxed);
        // 3. 构造 envelope
        let envelope = StreamEventEnvelope::new(
            event,
            self.conversation_id,
            &self.session_id,
            turn,
            seq,
        );
        // 4. 序列化
        let json = serde_json::to_string(&envelope)?;
        // 5. 构造 channel 并发布
        let channel = publisher::stream_channel(self.conversation_id);
        publisher::publish(&self.pool, &channel, &json).await
    }

    fn set_turn(&self, turn: usize) {
        self.turn.store(turn, std::sync::atomic::Ordering::Relaxed);
    }
}
```

### NoopSink

```rust
/// 空事件 sink——丢弃所有事件（测试 / 纯内存模式使用）
pub struct NoopSink;

#[async_trait::async_trait]
impl StreamEventSink for NoopSink {
    async fn emit(&self, _event: AgentStreamEvent) -> anyhow::Result<()> {
        Ok(())
    }
}
```

### GenaiProvider::chat_stream

```rust
use futures::StreamExt;
use uuid::Uuid;

use crate::shared::schema::stream::AgentStreamEvent;
use super::provider_trait::{LlmProvider, ProviderResponse, StopReason, StreamEventSink};

// ChatOptions 需要开启 capture 选项，用于流结束后聚合完整响应
use genai::chat::{ChatOptions, ChatStreamEvent};

impl GenaiProvider {
    /// 流式推理的内部实现（由 chat_stream trait 方法调用）
    ///
    /// 消费 genai ChatStream，翻译事件并发布，最终聚合为 ProviderResponse。
    async fn do_chat_stream(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
    ) -> anyhow::Result<ProviderResponse> {
        // 1. 转换 history → genai ChatRequest（复用现有 convert_history_to_genai）
        let chat_req = convert_history_to_genai(history, tools);

        // 2. 构造 ChatOptions——开启 capture，用于流结束后聚合完整响应
        let opts = ChatOptions::default()
            .with_capture_usage(true)        // 捕获 token 用量（计算成本）
            .with_capture_content(true);     // 捕获完整文本内容

        // 3. 发起流式请求
        let mut chat_stream = self.client
            .exec_chat_stream(&self.model, chat_req, Some(&opts))
            .await?;

        // 4. 发出 StreamStart
        sink.emit(AgentStreamEvent::StreamStart).await?;

        // 5. 状态跟踪（message_id 关联 start/delta/end）
        //    genai 不提供语义级 start/end 事件，由我们做状态机转换。
        //    每组 start/delta/end 共享一个 message_id。
        let mut text_message_id: Option<String> = None;       // TextStart 时分配
        let mut reason_message_id: Option<String> = None;     // ReasonStart 时分配
        let mut started_tool_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

        // 6. 消费流
        let mut stream_end_data: Option<genai::chat::StreamEnd> = None;
        while let Some(result) = chat_stream.next().await {
            match result? {
                ChatStreamEvent::Start => {
                    // genai 的 Start 事件，已被我们的 StreamStart 覆盖
                }

                ChatStreamEvent::Chunk(chunk) => {
                    // 文本增量
                    let msg_id = match &text_message_id {
                        Some(id) => id.clone(),
                        None => {
                            // 首次见到 text chunk → 分配 message_id + 发 TextStart
                            let id = Uuid::new_v4().to_string();
                            sink.emit(AgentStreamEvent::TextStart {
                                message_id: id.clone(),
                                meta: None,         // 当前始终 None，后续扩展时填充
                            }).await?;
                            text_message_id = Some(id.clone());
                            id
                        }
                    };
                    sink.emit(AgentStreamEvent::TextDelta {
                        message_id: msg_id,
                        delta: chunk.content.clone(),
                    }).await?;
                }

                ChatStreamEvent::ReasoningChunk(chunk) => {
                    // 推理增量（如 deepseek-reasoner 的思考过程）
                    let msg_id = match &reason_message_id {
                        Some(id) => id.clone(),
                        None => {
                            let id = Uuid::new_v4().to_string();
                            sink.emit(AgentStreamEvent::ReasonStart {
                                message_id: id.clone(),
                            }).await?;
                            reason_message_id = Some(id.clone());
                            id
                        }
                    };
                    sink.emit(AgentStreamEvent::ReasonDelta {
                        message_id: msg_id,
                        delta: chunk.content.clone(),
                    }).await?;
                }

                ChatStreamEvent::ToolCallChunk(chunk) => {
                    // 工具调用增量——message_id 直接用 tool_call_id
                    let tc = &chunk.tool_call;
                    let id = tc.call_id.clone();
                    let name = tc.fn_name.clone();

                    // 首次见到此 tool_call_id → ToolStart
                    if !started_tool_ids.contains(&id) {
                        started_tool_ids.insert(id.clone());
                        sink.emit(AgentStreamEvent::ToolStart {
                            message_id: id.clone(),         // = tool_call_id
                            tool_name: name.unwrap_or_default(),
                        }).await?;
                    }
                    // 参数增量
                    sink.emit(AgentStreamEvent::ToolDelta {
                        message_id: id.clone(),
                        delta: tc.fn_arguments.to_string(),
                    }).await?;
                }

                ChatStreamEvent::End(end) => {
                    stream_end_data = Some(end);
                }

                _ => {
                    // ThoughtSignatureChunk 等其他事件暂不处理
                }
            }
        }

        // 7. 从 StreamEnd 聚合 ProviderResponse（在发 End 事件之前提取，因为 whole 需要）
        let end = stream_end_data
            .ok_or_else(|| anyhow::anyhow!("流式响应异常终止：未收到 End 事件"))?;

        // 映射 stop_reason
        let stop_reason = map_genai_stop_reason(end.captured_stop_reason);

        // 提取完整文本
        let text = end.captured_first_text().map(|s| s.to_string());

        // 提取工具调用列表
        let tool_calls: Vec<ToolCall> = end
            .captured_tool_calls()
            .unwrap_or_default()
            .into_iter()
            .map(|tc| ToolCall {
                id: tc.call_id.clone(),
                name: tc.fn_name.clone().unwrap_or_default(),
                args: tc.fn_arguments.clone(),
            })
            .collect();

        // 计算成本
        let cost_usd = end.captured_usage
            .as_ref()
            .map(|usage| calculate_cost(usage, &self.model))
            .unwrap_or(0.0);

        // 8. 发出各内容的 End 事件（如果曾 Started），TextEnd 携带 whole
        if let Some(msg_id) = &text_message_id {
            sink.emit(AgentStreamEvent::TextEnd {
                message_id: msg_id.clone(),
                whole: text.clone(),      // 从聚合结果填充完整文本
            }).await?;
        }
        if let Some(msg_id) = &reason_message_id {
            sink.emit(AgentStreamEvent::ReasonEnd {
                message_id: msg_id.clone(),
            }).await?;
        }
        for id in &started_tool_ids {
            sink.emit(AgentStreamEvent::ToolEnd {
                message_id: id.clone(),
            }).await?;
        }

        // 9. 发出 StreamEnd
        let stop_reason_str = match &stop_reason {
            StopReason::EndTurn => "end_turn",
            StopReason::ToolUse => "tool_use",
            StopReason::MaxTokens => "max_tokens",
            StopReason::Other(s) => s,
        };
        sink.emit(AgentStreamEvent::StreamEnd {
            stop_reason: stop_reason_str.to_string(),
        }).await?;

        // 10. 返回 ProviderResponse（与 chat() 返回值格式完全一致）
        Ok(ProviderResponse {
            stop_reason,
            text,
            tool_calls,
            cost_usd,
        })
    }
}

/// genai StopReason → 我们的 StopReason（复用或内联 convert_genai_response 的映射逻辑）
fn map_genai_stop_reason(reason: Option<genai::chat::StopReason>) -> StopReason {
    { ... }
}
```

### trait 方法覆盖

```rust
#[async_trait::async_trait]
impl LlmProvider for GenaiProvider {
    // chat() 保留不变
    async fn chat(&self, history: &ConversationHistory, tools: &[ToolSpec]) -> anyhow::Result<ProviderResponse> {
        // ... 现有实现不变 ...
    }

    // 覆盖 chat_stream 为真正的流式实现
    async fn chat_stream(
        &self,
        history: &ConversationHistory,
        tools: &[ToolSpec],
        sink: &dyn StreamEventSink,
    ) -> anyhow::Result<ProviderResponse> {
        self.do_chat_stream(history, tools, sink).await
    }
}
```

---

## 调用关系

```
                         GenaiProvider::chat_stream
                                    │
                     ┌──────────────┼──────────────────┐
                     ▼              ▼                   ▼
              emit(StreamStart)  while chunk {      emit(StreamEnd)
                                emit(delta(s))         │
                                }                      │
                     │              │                   │
                     ▼              ▼                   ▼
              ┌──────────────────────────────────────────────┐
              │            StreamEventSink trait               │
              └──────────────┬───────────────────────────────┘
                             │
              ┌──────────────┴───────────────────────────────┐
              │            RedisStreamSink                    │
              │  1. sequence.fetch_add()                      │
              │  2. StreamEventEnvelope::new(event, ...)      │
              │  3. serde_json::to_string(&envelope)          │
              │  4. publisher::publish(&pool, channel, json)  │
              └──────────────────────────────────────────────┘
                             │
                             ▼ StreamEnd 聚合完毕
                    返回 ProviderResponse
                    （与 chat() 返回值完全一致）
```

### genai ChatStreamEvent → AgentStreamEvent 映射表

| genai 事件 | 状态跟踪 | 发出的 AgentStreamEvent |
|:---|:---|:---|
| `Start` | — | （已被 StreamStart 覆盖） |
| `Chunk(text)` | `text_message_id == None` → 分配 UUID | `TextStart { message_id, meta: None }` + `TextDelta { message_id, delta }` |
| `Chunk(text)` | `text_message_id == Some(id)` | `TextDelta { message_id: id, delta }` |
| `ReasoningChunk(text)` | `reason_message_id == None` → 分配 UUID | `ReasonStart { message_id }` + `ReasonDelta { message_id, delta }` |
| `ReasoningChunk(text)` | `reason_message_id == Some(id)` | `ReasonDelta { message_id: id, delta }` |
| `ToolCallChunk(tc)` | `id` 不在 set 中 → 加入 | `ToolStart { message_id: id, tool_name }` + `ToolDelta { message_id: id, delta }` |
| `ToolCallChunk(tc)` | `id` 已在 set 中 | `ToolDelta { message_id: id, delta }` |
| `End(end)` | 收集 StreamEnd | 聚合后补发 `TextEnd { message_id, whole }` / `ReasonEnd { message_id }` / `ToolEnd { message_id }` |

### message_id 生命周期流转

```
首个 text chunk 到来
  │ Uuid::new_v4() 分配 message_id
  ▼
TextStart { message_id, meta: None }
  │
  ▼
TextDelta { message_id, delta } ──▶ TextDelta { message_id, delta } ──▶ ...
  │
  │ (流结束，从 capture_content 提取完整文本)
  ▼
TextEnd { message_id, whole: Some(完整文本) }

── tool 的 message_id 直接用 tool_call_id（天然唯一）──
ToolStart { message_id: tool_call_id, tool_name }
  │
  ▼
ToolDelta { message_id: tool_call_id, delta } ──▶ ...
  │
  ▼
ToolEnd { message_id: tool_call_id }
```

---

## 设计要点

1. **message_id 的生成与跟踪（核心）**
   - `TextStart` / `ReasonStart`：首个 chunk 到来时调用 `Uuid::new_v4()` 分配
   - `ToolStart`：直接用 genai 返回的 `tool_call_id`（天然唯一，且与后续 `ContentBlock::ToolUse.id` 一致）
   - 用 `Option<String>` 跟踪当前活跃的 message_id（`text_message_id` / `reason_message_id`），`HashSet<String>` 跟踪已 start 的 tool
   - 前端用 message_id 将 delta 归属到正确的 start，丢包/并发场景下不混淆

2. **TextEnd 携带 whole（完整文本）**
   - 从 genai 的 `capture_content` 提取完整文本，填入 TextEnd 的 whole 字段
   - 前端可用 whole 校正累积的 delta（防止丢包导致内容不完整）
   - 注意：whole 在发 End 事件之前提取（代码步骤 7 先于步骤 8），因为 text 变量被 whole 引用

3. **meta 始终为 None（当前版本）**
   - `TextStart { meta: None }` —— 这是后续扩展的占位设计
   - 未来 data 产物流等扩展场景通过 meta 区分类型，不再新增 type
   - Provider 当前不关心 meta，只是留出字段占位

4. **genai 不提供语义级 start/end 事件，需要自己做状态机转换**
   - genai 的 `ChatStreamEvent` 只有 `Chunk` / `ReasoningChunk` / `ToolCallChunk` / `End`
   - 我们通过 `text_message_id` / `reason_message_id` / `started_tool_ids` 跟踪状态：
     - 第一次收到 Chunk → 分配 message_id + 发 `TextStart`，再发 `TextDelta`
     - 流结束后（收到 End），如果 `text_message_id.is_some()` → 发 `TextEnd { whole }`
   - 这确保前端能收到完整的 start / delta / end 生命周期

5. **为什么用 ChatOptions 的 capture 而不是自己累积字符串？**
   - genai 的 `with_capture_content(true)` + `with_capture_usage(true)` 会在内部累积完整内容
   - 流结束后 `StreamEnd.captured_first_text()` / `captured_tool_calls()` 直接给出完整结果
   - 自己累积字符串容易出错（特别是 tool_call 参数的拼接），复用 genai 的 capture 更可靠
   - whole 字段也直接来自 capture_content

6. **emit 失败的处理策略：warn 但不中断**
   - `sink.emit()` 返回 Err 时，Provider 应 warn 日志但继续消费流
   - 原因：redis 连接闪断不应导致 agent 核心推理中断
   - 具体实现：在消费循环中对 `sink.emit().await` 的结果用 `if let Err(e) = ... { tracing::warn!(...) }` 处理

7. **stop_reason 的映射复用现有逻辑**
   - 现有 `convert_genai_response` 中已有 genai `StopReason` → 我们的 `StopReason` 的映射
   - 此处提取为独立函数 `map_genai_stop_reason`，供流式和非流式两条路径共用
   - 避免重复代码（coding-rule §8 复用原则）

8. **NoopSink 的存在意义**
   - 纯内存模式（`conversation_id == None`）不需要 redis 发布
   - 测试场景也不需要
   - NoopSink 让 LoopEngine 统一走 `chat_stream` 路径，无需条件分支

9. **RedisStreamSink 用原子类型而非 Mutex**
   - `turn` 和 `sequence` 用 `AtomicUsize` / `AtomicU64`
   - 避免异步锁的开销和死锁风险
   - `set_turn` 是同步方法，配合 `&self`（不可变引用）+ 原子内部可变性
