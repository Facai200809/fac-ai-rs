# 步骤 3：单元测试更新与补充

> 文件：`src/test/unit/loop_engine.rs`
> 依赖：[步骤 1](./01-finish-path-checkpoint-materialize.md)、[步骤 2](./02-text-message-events.md)（终止块行为与事件已就绪）

---

## 目标

让 finish 路径的新行为可被单测锁定：物化消息落库（内存历史 +1）、TEXT_MESSAGE 三段式事件发布、空 summary 跳过物化。测试归口 `src/test/unit/`（`rules/test-rule.md` §1 红线，禁止业务源码散落测试）。

---

## 模块结构

```
src/test/unit/
└── loop_engine.rs        ← 更新既有 finish 用例 + 新增 RecordingSink + 两个新用例
```

---

## 核心定义

### 新增事件录制 sink（测试内）

```rust
/// 录制 sink：捕获 LoopEngine 发布的事件序列（纯内存断言用）
struct RecordingSink {
    events: Mutex<Vec<AgentStreamEvent>>,
}

impl RecordingSink {
    fn new() -> Self { { ... } }
    fn snapshot(&self) -> Vec<AgentStreamEvent> { { ... } }
}

#[async_trait::async_trait]
impl StreamEventSink for RecordingSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> { { ... } }
    // set_coord 用默认空实现即可
}
```

> `RecordingSink` 放测试文件内部（非 `pub`），不污染 `src/agent/`。可参考 `NoopSink` 的最小实现。

---

## 测试用例

### 用例 1（更新既有）：`终止工具finish触发循环结束`

现有断言（`src/test/unit/loop_engine.rs` L640~L675）需更新消息数：

```rust
// 旧断言（bug 现状）：
assert_eq!(session.history.messages.len(), 4);  // system + user + assistant(tool_use) + tool_result

// 新断言（修复后）：
assert_eq!(session.history.messages.len(), 5);  // + 物化 assistant(text)

// 追加：物化消息形态断言
let last = session.history.messages.last().unwrap();
assert!(matches!(last.role, MessageRole::Assistant));
assert!(matches!(&last.content[..], [ContentBlock::Text { text }] if text == "任务已完成，结果如下..."));
```

### 用例 2（新增）：`finish物化消息发布TEXT_MESSAGE三段式事件`

```rust
#[tokio::test]
async fn finish物化消息发布text_message三段式事件() {
    // MockProvider 返回 finish 调用（summary = "最终答案"）
    // engine 用 Arc::new(RecordingSink::new()) 而非 NoopSink
    // run 后从 sink 快照中筛选 Text 系列事件：
    //   1. 存在 TextStart / TextDelta / TextEnd，且三者 message_id 一致
    //   2. TextDelta.delta == "最终答案"
    //   3. TextEnd.whole == Some("最终答案")
    //   4. 事件序列中 TEXT 段位于 TOOL_CALL 系列之后（可选，按序断言）
    { ... }
}
```

### 用例 3（新增）：`finish空summary跳过物化且不发事件`

```rust
#[tokio::test]
async fn finish空summary跳过物化且不发事件() {
    // MockProvider 返回 finish 调用（summary = ""）
    // engine 用 RecordingSink
    // run 后断言：
    //   1. 无任何 TextStart / TextDelta / TextEnd 事件
    //   2. session.history.messages.len() == 4（无物化消息，但 assistant(tool_use)+tool_result 保留）
    //   3. outcome == Completed { text: "" }
    { ... }
}
```

---

## 调用关系

```
测试用例 ──→ LoopEngine::new(Box::new(MockProvider), registry, HookEngine::new(),
                              None, Arc::new(RecordingSink), ContextConfig::default())
                  │
                  └─ engine.run(&mut session, input).await
                         ├─ 断言 session.history（物化消息）
                         ├─ 断言 sink.events（TEXT_MESSAGE 三段式）
                         └─ 断言 outcome（Completed）
```

---

## 设计要点

1. **纯内存模式即可断言落库语义**：单测 `store = None` 时 `persist_step` 为空操作，无法断言 DB 行；但「物化消息进 `delta_messages` 并 `session.append`」在内存即可断言（`history.messages.len()` + 消息形态）。真实 DB 落库由既有 `src/test/integration/checkpoint_smoke.rs` / `src/test/tmp/checkpoint.rs` 覆盖，本计划不强加 DB 集成测试（finish 落库走同一 `checkpoint()`，无新 SQL 路径）。

2. **`RecordingSink` 仅测试用、不 `pub`**：测试辅助类型留在测试文件，符合 `rules/test-rule.md` §1 归口规范；`StreamEventSink` 是 `agent` 层 trait，测试经 `crate::agent::provider::*` re-export 引用（与 `NoopSink` 同路径）。

3. **message_id 一致性断言**：三段式事件的 `message_id` 必须一致（Start/Delta/End 同 id），锁定「独立 messageId」且三段同源；这是事件侧最小关键不变量。

4. **空 summary 用例防回归**：`text.is_empty()` 是「不产生空消息」原则的 finish 路径投影，必须单独覆盖，防止未来有人误把空串也物化（历史 BUG：空 `[]` 消息污染 DB）。

5. **更新既有用例而非新增平行用例**：L640 用例已覆盖 finish 触发 Completed，直接在其上更新消息数断言 + 追加物化形态断言，避免两套平行 finish 用例（复用优先，不重复建设）。
