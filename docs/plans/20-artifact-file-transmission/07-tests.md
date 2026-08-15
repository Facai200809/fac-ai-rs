# 步骤 7：单元测试

> 文件：`src/test/unit/loop_engine.rs`、`src/test/unit/agent_store.rs`、`src/test/unit/agui_sink.rs`、`src/test/unit/agent_core.rs`、`src/test/unit/artifact_path.rs`（新文件）、`src/test/unit/mod.rs`（登记）、`src/test/unit/migration.rs`
> 依赖：[步骤 3](./03-checkpoint-artifact-paths.md)、[步骤 4](./04-write-file-three-actions.md)、[步骤 5](./05-media-route.md)、[步骤 6](./06-deprecate-artifact-sink.md)
> 决策依据：ADR-028 决策 3/5（三动作行为断言）、决策 6（Artifact 块过滤断言）、Q2（Custom→RAW 翻译断言）

---

## 目标

为产物文件传输全链路补单元测试：write_file 三动作断言（事件 / 消息 / paths 收集）、checkpoint artifact_paths 同事务追加、产物路径推导与越界、Custom→RAW 翻译、Artifact 块序列化与推理上下文过滤。测试归口 `src/test/unit/`，按功能点拆文件（`test-rule.md` §2）。

---

## 模块结构

```
src/test/unit/
├── mod.rs                    ← 新增 pub mod artifact_path;（已有模块不动）
├── loop_engine.rs            ← write_file 三动作断言（新增用例）
├── agent_store.rs            ← checkpoint artifact_paths 追加（新增用例）
├── agui_sink.rs              ← artifact-file-written Custom→RAW 翻译（新增用例）
├── agent_core.rs             ← ContentBlock::Artifact 序列化 round-trip（新增用例）
├── artifact_path.rs          ← 产物路径工具（新文件：相对/绝对/越界/白名单/workspace_relative_path）
└── migration.rs              ← 迁移登记完整性（新增登记项）
```

---

## 核心定义（测试用例伪代码，函数体 `{ ... }` 占位）

### 1. loop_engine.rs——write_file 三动作

```rust
/// write_file 完整成功 → 三动作：单发事件 + artifact 消息 + paths 收集
async fn write_file成功触发产物三动作() {
    // 复用既有 fixture：make_registry()（含 write_file 桩 StatefulTool）+ make_session()
    // ① StatefulTool.produces_artifact() 重写为 true，call 返回 ok，args 带 path
    // ② 捕获事件：用测试 sink（实现 StreamEventSink 收集 Vec<AgentStreamEvent>）替代 NoopSink
    // ③ 跑一轮 ToolUse(write_file) → EndTurn
    // 断言：
    //   - 事件流含 Custom { source: "artifact", event_type: "artifact-file-written",
    //     payload: { path: "data.json" } }，且仅一条（单发、非三段式）
    //   - session.history 含 assistant artifact 消息：role == Assistant、
    //     content == [ContentBlock::Artifact { path: "data.json" }]、坐标 == (batch, turn)
    //   - 本轮 persist_step 收集的 artifact_paths 含 "data.json"（经 checkpoint 落库断言在 agent_store.rs）
    { ... }
}

/// write_file 失败（is_error）→ 不触发任何产物动作
async fn write_file失败不登记产物() { ... }

/// write_file 被 Hook 拦截（Deny）→ 不登记产物
async fn write_file被拦截不登记产物() { ... }

/// 产物路径为 workspace 内绝对路径 → 归一为相对路径后登记
async fn write_file绝对路径归一再登记() { ... }

/// 一轮内多次 write_file → 各自登记、顺序一致
async fn 一轮多次write_file各自登记() { ... }
```

### 2. agent_store.rs——checkpoint artifact_paths 追加

```rust
/// checkpoint 携带 artifact_paths → 事务内追加到 conversation 列
async fn checkpoint追加artifact_paths() {
    // 真库（活体 PG）：创建 conversation → CheckpointDelta { artifact_paths: vec!["a.json"] }
    // → checkpoint() → 查 conversation.artifact_paths == ["a.json"]
    // → 再 checkpoint { artifact_paths: vec!["b.html"] } → 列 == ["a.json", "b.html"]（追加不去重）
    { ... }
}

/// artifact_paths 为空 → 列保持不变
async fn checkpoint空paths不改变列() { ... }
```

### 3. agui_sink.rs——Custom→RAW 翻译

```rust
/// artifact-file-written Custom 事件翻译为 RAW（源与 event_type 固定）
async fn artifact单发事件翻译为RAW() {
    // RunState::on_event(Custom { source: "artifact", event_type: "artifact-file-written",
    //   payload: { "path": "data.json" } })
    // 断言：AguiEvent::Raw { event: { "type": "artifact-file-written", "path": "data.json" },
    //   source: Some("artifact") }
    { ... }
}
```

### 4. agent_core.rs——Artifact 块序列化

```rust
/// Artifact 块序列化 tag = artifact（与 Text/ToolUse 同规则）
async fn artifact块序列化roundtrip() {
    // ContentBlock::Artifact { path } → serde_json → { "type": "artifact", "path": "data.json" }
    // → 反序列化回 Artifact
    { ... }
}

/// 推理上下文过滤：convert_blocks_to_parts 跳过 Artifact 块（provider 侧）
async fn artifact块不进provider序列化() {
    // convert_blocks_to_parts([Text, Artifact, ToolUse]) → 无 Artifact 对应 part
    { ... }
}

/// 纯 Artifact 消息在 convert_history_to_genai 整条跳过（不产生空 content 的 ChatMessage）
async fn 纯artifact消息不产生空content请求() {
    // history = [system, user(text), assistant([Artifact{path}])]
    // convert_history_to_genai → messages 中不包含该 assistant 消息（parts 为空整条跳过）
    // 断言：请求 messages 数 == 1（仅 user），无 content: [] 的 assistant 消息（review 修订：块级过滤的配套）
    { ... }
}
```

### 5. artifact_path.rs（新文件）——产物路径工具

```rust
/// 相对路径拼接 workspace 前缀
async fn 相对路径拼接workspace前缀() { ... }
/// `..` 越界被拒（根层级）
async fn 相对路径越界被拒() { ... }
/// workspace 内绝对路径放行、外绝对路径拒绝
async fn 绝对路径仅限workspace内() { ... }
/// workspace_relative_path：相对原样 / 绝对 strip 前缀 / 越界 None
async fn 相对路径推导归一() { ... }
/// 白名单：md/json/html/ts/tsx/svg 放行，其余拒绝
async fn 产物类型白名单校验() { ... }
```

### 6. migration.rs——登记完整性

```rust
/// 新迁移已登记（m20260816_000001_artifact_paths 在 Migrator::migrations）
async fn artifact_paths迁移已登记() { ... }
```

---

## 调用关系

```
三动作用例（loop_engine.rs）          ← 被测：run_inner FEEDBACK + register_written_artifact
checkpoint 追加用例（agent_store.rs）  ← 被测：ConversationContext::checkpoint
翻译用例（agui_sink.rs）               ← 被测：RunState::on_event（零改动，回归验证复用通道）
序列化用例（agent_core.rs）            ← 被测：ContentBlock serde + convert_blocks_to_parts 过滤
路径用例（artifact_path.rs）           ← 被测：shared/schema/artifact.rs 路径工具
```

---

## 设计要点

1. **测试归口与命名**：全部落 `src/test/unit/` 对应功能点文件（`test-rule.md` §1/§2 红线），`mod.rs` 只登记不放用例；测试函数中文命名描述被测行为；断言用 `assert_eq!` / `assert!`，测试内允许 `.unwrap()`。

2. **事件捕获用测试 sink**：既有 `loop_engine` 测试用 `NoopSink` 丢弃事件，三动作用例需捕获事件流——`src/test/unit/loop_engine.rs` 内新建收集型 sink（实现 `StreamEventSink`，把 `AgentStreamEvent` push 进 `Arc<Mutex<Vec<_>>>`），断言「Custom artifact-file-written 恰好一条」。这与 `agui_sink.rs` 的翻译断言分层：loop_engine 测「发了什么内部事件」，agui_sink 测「翻译成什么 wire 事件」。

3. **`produces_artifact` 桩的适配**：既有 `StatefulTool`（名字恰为 "write_file"）需重写 `produces_artifact() -> true` 并在 `call` 返回 ok；失败/拦截用例复用 `DenyAllHook` 或让桩按参数返回 error。**注意**：`loop_engine.rs` 三动作依赖 `registry.get(tool_name)` 查 trait 标记——测试桩与真实 `WriteFileTool` 行为一致即可，不依赖真实 data.rs。

4. **checkpoint 用例需要活体 PG**：`agent_store.rs` 既有 checkpoint 用例走真库（集成冒烟同款），新增 artifact_paths 追加用例沿用该模式（`#[ignore]` 或经 `test/tmp/` 基础设施按现有惯例）；若 agent_store 既有用例是纯内存/模拟，则追加「列追加」用例按项目既有 DB 测试模式放置。

5. **翻译用例零被测改动**：`Custom→RAW` 是既有实现（ADR-013 建），本用例是「新事件约定」的回归锁——防止未来 stream_sink 重构破坏 artifact-file-written 通道；同时验证 payload 合并语义（path 进 event 顶层而非嵌套）。
