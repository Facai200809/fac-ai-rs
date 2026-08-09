# 步骤 05：MESSAGES_SNAPSHOT（消息历史快照）

> 文件：`src/worker/mod.rs`、`src/agent/repl.rs`
> 依赖：[步骤 01](./01-wire-types.md)、[步骤 02](./02-sink-translation.md)
> 可与 [步骤 03](./03-interrupt-integration.md) / [步骤 04](./04-tool-result.md) 并行

---

## 目标

在 SSE 连接建立后、Worker 开始执行 job 前，查询 conversation 历史消息并推送 `MESSAGES_SNAPSHOT`，使前端能恢复完整对话记录（断线重连 / 首次加载）。

---

## 模块结构

```
src/worker/
└── mod.rs            ← execute_job_inner() 在 session.chat() 前调用 emit_messages_snapshot

src/agent/
└── repl.rs           ← AgentSession 新增 emit_messages_snapshot 方法（CLI/Worker 复用）
```

---

## 核心定义

### 方案选择

MESSAGES_SNAPSHOT 有两种推送时机：

| 方案 | 时机 | 优点 | 缺点 |
|------|------|------|------|
| A（推荐） | Worker 开始执行 job 时，RUN_STARTED 前 | Worker 有 DB 连接 + 消息查询逻辑 | SSE 订阅与快照推送间有微小窗口 |
| B | Gateway chat handler 写入 job 后 | Gateway 直接推 | Gateway 需查消息表 + 序列化 |

**选择方案 A**：Worker 执行 job 时推送。理由：
- Worker 已有 `ConversationContext`（DB 连接 + 身份缓存），查询历史消息零额外成本
- `load_checkpoint()` 已加载全部消息，只需格式转换
- Gateway 保持轻量（只做路由 + 鉴权 + 队列写入）

### Worker 推送逻辑（伪代码）

在 `worker/mod.rs::execute_job_inner()` 中，`session.chat()` 前新增：

```rust
async fn execute_job_inner(cfg: &AppConfig, job_model: &run_job::Model) -> anyhow::Result<()> {
    let mut session = AgentSession::new_persistent(cfg, job_model.conversation_id).await?;

    match job_model.job_type.as_str() {
        "run" => {
            // ── P2-04: 推送历史消息快照 ──
            session.emit_messages_snapshot().await;

            let input = job_model.input_text.as_deref().unwrap_or("");
            let outcome = session.chat(input).await?;
            handle_outcome(outcome);
        }
        "resume" => {
            // resume 不推送快照（前端已有历史）
            // ...
        }
        // ...
    }
}
```

### AgentSession 新增方法

```rust
impl AgentSession {
    /// 推送历史消息快照（P2-04 MESSAGES_SNAPSHOT）
    ///
    /// 从 DB 加载 conversation 全部消息，转换为 AG-UI Message 格式后经 sink 发布。
    /// 仅 "run" job 调用（resume 场景前端已有历史）。
    pub async fn emit_messages_snapshot(&mut self) {
        // 1. 从 store 加载消息
        // 2. 格式转换为 AG-UI Message JSON（role + content + id）
        // 3. emit(AgentStreamEvent::MessagesSnapshot { messages })
    }
}
```

### AG-UI Message 格式转换

```json
{
  "id": "msg_uuid 或 db_id",
  "role": "user | assistant | system | tool",
  "content": "消息文本内容"
}
```

---

## 调用关系

```
Worker execute_job_inner()
    │
    ├── session.emit_messages_snapshot()
    │     │
    │     ├── store.load_messages() → Vec<Message>
    │     │
    │     └── emit(MessagesSnapshot { messages }) → sink → MESSAGES_SNAPSHOT
    │           │
    │           ▼
    │         redis PUBLISH → SSE data 行 → 前端恢复历史
    │
    └── session.chat(input) → RUN_STARTED → ... → RUN_FINISHED
```

---

## 设计要点

1. **推送时机在 RUN_STARTED 前**：前端收到 MESSAGES_SNAPSHOT 后立即渲染历史记录，随后收到 RUN_STARTED 开始新一轮 run 的流式输出。

2. **纯内存模式不推送快照**：`NoopSink` 丢弃所有事件，纯内存模式无消息持久化，调用 `emit_messages_snapshot` 是空操作。

3. **消息格式简化**：MAS 内部 `Message` 的 `content` 字段为 `String`（非 `ContentBlock` 数组），直接映射为 AG-UI `Message.content`。工具调用的 `tool_calls` 等复杂结构暂不放入快照（当前无前端消费需求）。

4. **resume job 不推送快照**：resume 是恢复挂起的 run，前端在前一次 run 的 SSE 中已收到全部消息，不需要重复推送。
