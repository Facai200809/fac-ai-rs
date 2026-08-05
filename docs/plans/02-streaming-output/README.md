# 02 Agent 流式输出改造计划

> 依据用户需求：在 master loop 主线流程不变的前提下，将 LLM 调用从非流式 `chat` 改为流式 `chat_stream`，
> 流式 chunk 经 redis pub/sub 通道发布事件，agent 层只管消息生产，gateway 消费侧后续独立设计。

---

## 目标

在不改变 master loop 任何决策/工具调用/过程流转逻辑的前提下，将 Provider 层的 LLM 调用从「整体返回」改为「流式接收 + redis 事件发布」，流接收完毕后返回与原来完全一致的 `ProviderResponse`，LoopEngine 照常触发下一步动作。

通过 `mas agent run "你的问题" --conversation-id 123` 验证：终端正常输出 + redis 通道可观察到流式事件。

---

## 改造原则（三句话）

1. **主线流程不变**——LoopEngine 的 reason → tool → feedback 循环零改动，只是 `provider.chat()` 换成 `provider.chat_stream()`
2. **chunk → event → redis**——Provider 在消费流式 chunk 时，包装成结构化事件 JSON，发布到 redis pub/sub 通道
3. **流结束 → 返回 ProviderResponse → LoopEngine 继续**——聚合逻辑与现有 `chat` 收到完整 response 触发下一步一模一样

---

## 架构总览

```
                     ┌─────────────────────────────────────┐
                     │         LoopEngine (不变)            │
                     │  reason → tool → feedback 循环       │
                     │  chat() 改为 chat_stream()           │
                     └──────────────┬──────────────────────┘
                                    │ chat_stream(history, tools, sink)
                                    ▼
              ┌──────────────────────────────────────────────┐
              │            LlmProvider trait                  │
              │  + chat_stream()  ← 新增方法                  │
              │  + StreamEventSink trait  ← 新增接口           │
              └──────────────┬───────────────────────────────┘
                             │
              ┌──────────────┴───────────────────────────────┐
              │           GenaiProvider                        │
              │  exec_chat_stream() → 消费 ChatStream          │
              │  chunk → sink.emit(event) → redis PUBLISH      │
              │  stream end → 聚合 → ProviderResponse          │
              └──────────────┬───────────────────────────────┘
                             │ emit(AgentStreamEvent)
                             ▼
              ┌──────────────────────────────────────────────┐
              │         RedisStreamSink                        │
              │  包装 StreamEventEnvelope (含元信息)            │
              │  redis::cmd("PUBLISH") → channel              │
              └──────────────┬───────────────────────────────┘
                             │ PUBLISH agent:stream:{conv_id}
                             ▼
                    ┌─────────────────┐
                    │   Redis Pub/Sub  │
                    └────────┬─────────┘
                             │ (gateway 消费侧，后续独立实现)
                             ▼
                       前端 WebSocket / SSE
```

### 文件结构

```
src/shared/
├── schema/
│   ├── mod.rs                        ← 登记 pub mod stream;
│   └── stream.rs                     ← 步骤 1：AgentStreamEvent + StreamEventEnvelope
│
├── redis/
│   ├── mod.rs                        ← 登记 pub mod publisher;
│   ├── connector.rs                  ← (已有) create_pool
│   └── publisher.rs                  ← 步骤 2：publish() 通用发布封装
│
src/agent/
├── provider/
│   ├── mod.rs                        ← 步骤 3：re-export 新类型
│   ├── trait.rs                      ← 步骤 3：StreamEventSink trait + chat_stream 方法
│   ├── core.rs                       ← 步骤 4：GenaiProvider::chat_stream 实现
│   └── stream_sink.rs                ← 步骤 4：RedisStreamSink + NoopSink 实现
│
├── loop_engine.rs                    ← 步骤 5：chat() → chat_stream()
└── mod.rs                            ← 步骤 5：构造 RedisStreamSink 并传入 LoopEngine
```

---

## 步骤索引

| 步骤 | 文档 | 内容 | 依赖 |
|:----:|------|------|------|
| 1 | [01-event-schema.md](./01-event-schema.md) | 流式事件类型定义（AgentStreamEvent + StreamEventEnvelope） | 无 |
| 2 | [02-redis-publisher.md](./02-redis-publisher.md) | Redis 发布工具封装（publish + channel 命名规则） | 无 |
| 3 | [03-provider-stream.md](./03-provider-stream.md) | StreamEventSink trait + LlmProvider::chat_stream 接口定义 | 无 |
| 4 | [04-stream-impl.md](./04-stream-impl.md) | GenaiProvider 流式实现 + RedisStreamSink / NoopSink | 步骤 1、2、3 |
| 5 | [05-loop-integration.md](./05-loop-integration.md) | LoopEngine 改造 + agent run 入口构造 sink | 步骤 3、4 |
| 6 | [06-integration.md](./06-integration.md) | 集成验证：编译 + 测试 + 连通性 | 步骤 1~5 |

---

## 依赖关系

```
步骤1 事件类型        步骤2 Redis发布       步骤3 Sink trait
  (shared/schema)      (shared/redis)       (agent/provider)
         │                   │                     │
         └───────────────────┼─────────────────────┘
                             ▼
                    ┌─ 步骤4 实现 ─┐
                    │ GenaiProvider │
                    │ + Sinks       │
                    └───────┬───────┘
                            │
                            ▼
                   步骤5 LoopEngine 改造
                            │
                            ▼
                   步骤6 集成验证
```

- **步骤 1 / 2 / 3 无互相依赖，可完全并行开发**
- 步骤 4 是汇聚点，依赖前三步的类型定义
- 步骤 5 依赖步骤 3（trait）和步骤 4（GenaiProvider 实现）
- 步骤 6 依赖全部前置步骤

---

## 事件类型设计总览

采用 start / delta / end 生命周期模式，按内容类型分组。
**每组 start/delta/end 共享一个 `message_id`**，用于关联生命周期。

| 生命周期事件 | text（文本，通用载体） | reason（推理） | tool（工具调用） |
|:---:|:---:|:---:|:---:|
| start | `TextStart { message_id, meta }` | `ReasonStart { message_id }` | `ToolStart { message_id, tool_name }` |
| delta | `TextDelta { message_id, delta }` | `ReasonDelta { message_id, delta }` | `ToolDelta { message_id, delta }` |
| end | `TextEnd { message_id, whole }` | `ReasonEnd { message_id }` | `ToolEnd { message_id }` |

外加流级别事件（无 message_id）：`StreamStart` / `StreamEnd { stop_reason }` / `StreamError { error }`。

### message_id 规则
- `TextStart` / `ReasonStart`：Provider 分配 UUID（首个 chunk 到来时）
- `ToolStart`：直接使用 genai 返回的 `tool_call_id`（天然唯一）
- 前端用 message_id 将 delta 归属到正确的 start，丢包/并发场景下不混淆

### meta 信封头（扩展占位）
- `TextStart` 的 `meta: Option<serde_json::Value>` 是可选信封头
- 当前始终为 `None`——留出字段占位
- 后续扩展（如 data 产物流）走 text 系列 + meta 区分类型，不再新增 type

### TextEnd 的 whole
- `whole: Option<String>` 从聚合结果填充完整文本
- 前端可用 whole 校正累积的 delta（防止丢包导致内容不完整）

每个事件通过 `StreamEventEnvelope` 包装，附加 `conversation_id` / `session_id` / `turn` / `sequence` / `timestamp` 元信息后序列化为扁平 JSON 发布到 redis。

---

## 约定

- 依赖方向遵守 [ARCHITECTURE.md](../../ARCHITECTURE.md)：`agent → shared`
- 流式事件类型放 `shared/schema/stream.rs`（agent 生产 + gateway 消费，跨层共享）
- redis 发布封装放 `shared/redis/publisher.rs`（通用 redis 操作）
- StreamEventSink trait 放 `agent/provider/trait.rs`（纯运行时接口，不跨层）
- 跨模块用绝对路径 import，错误统一 `anyhow::Result`，日志用 `tracing`
- 注释中文，公开函数带 `///` 文档注释
