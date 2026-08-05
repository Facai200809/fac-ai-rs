# 步骤 6：集成验证

> 文件：`src/test/unit/stream_event.rs`（新增）、`src/test/unit/loop_engine.rs`（修改）、`spec/agent-contract.md`（更新）
> 依赖：步骤 1~5 全部完成

---

## 目标

1. 编译验证（`cargo check` / `cargo build`）
2. 单元测试：事件类型序列化、NoopSink 行为、LoopEngine 适配新签名
3. 契约文档同步更新
4. 连通性验证（需活体 LLM + redis）

---

## 验证清单

### 6.1 编译验证

```bash
# 全项目编译
cargo check

# 依赖方向自检（应全部无输出）
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/
grep -rn "use crate::shared::models" src/shared/db/
grep -rn "use crate::shared::db" src/shared/models/
```

### 6.2 单元测试

**新增测试文件：`src/test/unit/stream_event.rs`**

| 测试用例 | 验证点 |
|:---|:---|
| `TextDelta 序列化为扁平 JSON` | `#[serde(flatten)]` 生效，`type` 字段在顶层 |
| `TextStart 包含 message_id 和 meta` | message_id 字段存在，meta 为 None 时序列化后不出现 |
| `StreamEventEnvelope 包含完整元信息` | conversation_id / turn / sequence / timestamp 字段存在 |
| `TextEnd 携带 whole` | whole 字段可选，Some 时序列化出现，None 时不出现 |
| `ToolStart message_id = tool_call_id` | 工具事件的 message_id 与 call_id 一致 |
| `反序列化往返一致` | 序列化后再反序列化，字段值不变 |

**修改测试文件：`src/test/unit/loop_engine.rs`**

| 测试用例 | 验证点 |
|:---|:---|
| `LoopEngine 构造补传 NoopSink` | 新签名编译通过 |
| `纯内存模式 LoopEngine 正常运行` | chat_stream 默认实现（调用 chat）行为正确 |

**修改测试文件：`src/test/unit/provider.rs`**

| 测试用例 | 验证点 |
|:---|:---|
| `MockProvider 实现 chat_stream 默认退化` | trait 默认实现调用 chat() |
| `NoopSink emit 返回 Ok` | 空实现不报错 |

### 6.3 契约文档更新

**`spec/agent-contract.md` 需要更新的章节：**

| 章节 | 改动内容 |
|:---|:---|
| §1 状态机流转 | `provider.chat(history, tools)` → `provider.chat_stream(history, tools, sink)` |
| §6 Provider 适配 | 新增 `chat_stream()` 方法行；删除「流式不纳入 trait」说明；新增 StreamEventSink trait 描述 |
| §6（新增小节） | 流式事件类型表（AgentStreamEvent 枚举值 + 语义说明） |
| §6（新增小节） | Redis pub/sub channel 命名规则 `agent:stream:{conversation_id}` |

### 6.4 连通性验证（需活体环境）

```bash
# 1. 确保 redis 运行
redis-cli ping  # → PONG

# 2. 在另一个终端订阅流式事件 channel
redis-cli SUBSCRIBE agent:stream:123

# 3. 运行 agent（持久化模式）
mas agent run "用三句话介绍 Rust" --conversation-id 123

# 4. 预期结果
#    - 终端正常输出最终回答
#    - redis-cli 订阅端收到多条 JSON 事件消息：
#      {"type":"stream_start","conversation_id":123,...}
#      {"type":"text_start","message_id":"uuid-xxx","conversation_id":123,...}
#      {"type":"text_delta","message_id":"uuid-xxx","delta":"Rust","conversation_id":123,...}
#      {"type":"text_delta","message_id":"uuid-xxx","delta":"是一种","conversation_id":123,...}
#      {"type":"text_end","message_id":"uuid-xxx","whole":"Rust是一种...","conversation_id":123,...}
#      {"type":"stream_end","stop_reason":"end_turn","conversation_id":123,...}
#
# 注意：同组的 text_start / text_delta / text_end 共享同一个 message_id
```

---

## 设计要点

1. **单元测试聚焦可测部分**
   - 事件类型的序列化/反序列化是纯逻辑，可完整测试
   - NoopSink 是空实现，测试其 `emit` 返回 `Ok(())` 即可
   - GenaiProvider 的 `chat_stream` 需要活体 LLM，不在单元测试范围（标 `#[ignore]` 或放 `test/tmp/`）

2. **测试归口规范（test-rule.md）**
   - 新增 `src/test/unit/stream_event.rs`——聚焦事件序列化
   - `src/test/unit/loop_engine.rs`——修改现有 LoopEngine 测试，补传 `NoopSink`
   - `src/test/unit/provider.rs`——新增 MockProvider 的 `chat_stream` 默认退化测试
   - 在 `src/test/unit/mod.rs` 登记 `pub mod stream_event;`

3. **契约文档的时效性**
   - agent-contract.md 当前写「流式不纳入 trait」，本次改造后此描述过时
   - 必须同步更新，否则 mas-selfcheck 的「行为契约同步检查」会报告不一致
   - 新增 StreamEventSink 和事件类型的描述，确保契约完整反映新行为

4. **验收标准**
   - `cargo check` 零错误
   - `cargo test --lib` 全部通过
   - 依赖方向自检无输出
   - 连通性验证：redis 订阅端能收到结构正确的 JSON 事件流
