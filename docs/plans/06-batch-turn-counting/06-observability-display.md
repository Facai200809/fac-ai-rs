# 步骤 6：可观测展示（事件流坐标 + REPL 展示）

> 文件：`src/agent/provider/trait.rs`、`src/agent/provider/stream_sink.rs`、`src/shared/schema/stream.rs`、`src/agent/repl.rs`
> 依赖：[步骤 1](./01-budget-batch-counting.md)、[步骤 4](./04-loop-engine-integration.md)

---

## 目标

可观测跟踪落地：流式事件携带 batch 坐标（`StreamEventSink::set_coord` + `StreamEventEnvelope.batch`）；REPL status / budget 展示 batch / turn / total_turns，直观呈现「第几次输入、该次内第几轮、累计轮次」。

---

## 模块结构

```
src/agent/provider/
├── trait.rs          ← [改] StreamEventSink::set_turn → set_coord(batch, turn)（默认实现兼容）
└── stream_sink.rs    ← [改] RedisStreamSink 原子保存 batch + turn；NoopSink 无需改动（默认实现）
src/shared/schema/stream.rs   ← [改] StreamEventEnvelope + batch 字段
src/agent/repl.rs     ← [改] status / budget 展示
```

---

## 核心定义

```rust
// provider/trait.rs
pub trait StreamEventSink: Send + Sync {
    /// 更新当前推理坐标（批次 + 轮次；LoopEngine 每轮推理前调用）
    fn set_coord(&self, _batch: usize, _turn: usize) {}
    /* emit 等既有方法不变 */
}
```

```rust
// provider/stream_sink.rs
pub struct RedisStreamSink {
    /* 既有字段不变 */
    /// 当前批次（原子更新）
    batch: AtomicUsize,   // [新]
    /// 当前轮次（batch 内相对，原子更新）
    turn: AtomicUsize,
}

impl RedisStreamSink {
    pub fn new(pool: Pool, conversation_id: i64, session_id: String) -> Self {
        /* batch = 0, turn = 0 初始化 */
    }
}

#[async_trait::async_trait]
impl StreamEventSink for RedisStreamSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        let seq = self.sequence.fetch_add(1, Ordering::Relaxed);
        let batch = self.batch.load(Ordering::Relaxed);
        let turn = self.turn.load(Ordering::Relaxed);
        let envelope = StreamEventEnvelope::new(event, self.conversation_id, &self.session_id, batch, turn, seq);
        /* 发布不变 */
    }

    fn set_coord(&self, batch: usize, turn: usize) {
        self.batch.store(batch, Ordering::Relaxed);
        self.turn.store(turn, Ordering::Relaxed);
    }
}
```

```rust
// shared/schema/stream.rs
/// 流式事件信封——[`AgentStreamEvent`] + 传输元信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamEventEnvelope {
    #[serde(flatten)]
    pub event: AgentStreamEvent,
    pub conversation_id: i64,
    pub session_id: String,
    /// 当前批次（从 1 起；0 = 尚未有输入）
    pub batch: usize,          // [新]
    /// 当前推理轮次（batch 内相对，从 0 开始）
    pub turn: usize,
    pub sequence: u64,
    pub timestamp: i64,
}

impl StreamEventEnvelope {
    /// 构造事件信封（新增 batch 参数）
    pub fn new(event, conversation_id, session_id, batch: usize, turn: usize, sequence) -> Self { ... }
}
```

```rust
// agent/repl.rs——status / budget 展示（伪代码）
// 展示格式建议：
//   batch=2 turn=3 total_turns=12 cost=$0.42 max_turns=∞ max_cost=$5.00
// 要点：
// - batch == 0 → 显示 "-"（尚无输入）
// - max_turns == 0 → "∞"（沿用 05 计划「无限制」展示约定）
// - total_turns 为会话累计，单独呈现
```

---

## 调用关系

```
LoopEngine.run_inner ──▶ event_sink.set_coord(batch, turn) ──▶ RedisStreamSink 原子态
                                                                    │
Provider.chat_stream ──▶ emit(event) ──▶ StreamEventEnvelope{batch, turn, ...} ──▶ redis pub/sub ──▶ gateway 消费
REPL 会话运行 ──▶ status/budget 面板 ──▶ batch / turn / total_turns
```

---

## 设计要点

1. **`set_turn` 改为 `set_coord(batch, turn)`**：trait 方法带默认实现（`{}`），存量 hook 侧实现（RedisStreamSink）随本步骤改写；LoopEngine 是唯一调用方（步骤 4 已改为 set_coord），方法替换无遗漏面。**注意：`test/unit/provider.rs` 的 `noop_sink_set_turn_不报错` 用例直接调用 `sink.set_turn(5)`，方法移除后编译失败，本步骤须同步改为 `set_coord(1, 5)` 并断言坐标更新（用例归口见步骤 7）。**
2. **envelope 加字段向后兼容**：`batch: usize` 为序列化新增必填字段；agent 与 gateway 共用 `shared/schema/stream.rs` 类型，反序列化两侧同步编译，无 wire 漂移；Redis 上遗留旧格式事件（无 batch 字段）在 gateway 侧反序列化失败属可接受窗口（旧事件瞬态，不阻塞）。
3. **REPL 展示是 ADR-006「可观测跟踪」的直接收益点**：二维坐标（batch/turn）+ 累计值（total_turns）并排呈现，让用户与日志读者一眼对齐「第几次输入的第几轮」；展示格式与日志字段命名统一（`batch` / `turn` / `total_turns`）。
4. **本步骤为 P1 可裁剪**：若排期紧张可延后，不影响计数正确性与持久化闭环；但「便于后续做可观测跟踪」的决策意图依赖事件流坐标，建议随主流程一并合入。
