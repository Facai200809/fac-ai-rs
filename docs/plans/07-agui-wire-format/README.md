# 07 流式输出 AG-UI 协议改造计划

> 依据 [docs/design/ag-ui-流式输出改造方案.md](../../design/ag-ui-流式输出改造方案.md)（2026-08-07 核验版）：
> AG-UI 是**事件流协议**（非 parts 消息模型），官方事件与 MAS 现有 `AgentStreamEvent`
> 的 start/delta/end 生命周期**近乎 1:1 同构**。
> 改造保留 `StreamEventSink` 接口与 redis 通道，仅将**线上载荷格式**替换为 AG-UI 事件 JSON。

---

## 目标

在不改动 LoopEngine 主循环、不动 `LlmProvider::chat_stream` 与 `StreamEventSink` trait 接口的前提下，
把 redis 通道上的流式载荷从自有 `StreamEventEnvelope` 格式切换为 **AG-UI 事件 JSON**（官方协议），
web-panel / gateway 未来可直接对接官方 SDK 与 CopilotKit 生态。

验证命令：`cargo test` 全量通过 + `mas agent run "x" --conversation-id N` 终端输出与改造前一致 +
redis 通道载荷为 AG-UI 事件 JSON（`redis-cli SUBSCRIBE agent:stream:{N}` 观察）。

---

## 改造原则（三句话）

1. **接口不动，载荷换格式**——`chat_stream(history, tools, sink)` 与 `sink.emit(AgentStreamEvent)` 签名不变；Provider 继续产出内部语义事件（生产端零改动）。
2. **sink 边界做 AG-UI 编码**——`RedisStreamSink` 把 `AgentStreamEvent` 翻译为 AG-UI 事件 JSON 发布，仅需维护"当前 run"两个字段（runId / parentRunId），无需 part 聚合状态。
3. **redis 通道不变**——channel 名仍为 `agent:stream:{conversation_id}`，一条 PUBLISH = 一个 AG-UI 事件 JSON；`sequence` 保留为扩展字段兜底排序。

---

## 架构总览

```
                     ┌─────────────────────────────────────┐
                     │         LoopEngine (不变)            │
                     │  chat_stream(history, tools, sink)   │
                     └──────────────┬──────────────────────┘
                                    │ sink.emit(AgentStreamEvent)   ← 内部语义事件（不变）
                                    ▼
              ┌──────────────────────────────────────────────┐
              │      RedisStreamSink (步骤 2 改造)             │
              │  · Mutex<Option<RunState>>（runId 链）         │
              │  · translate() 纯函数：内部事件 → AG-UI 事件    │
              │  · AguiEnvelope 序列化 → PUBLISH               │
              └──────────────┬───────────────────────────────┘
                             │ PUBLISH agent:stream:{conversation_id}
                             ▼
                       Redis Pub/Sub
                             │
              ┌──────────────┴───────────────┐
              ▼                              ▼
        CLI StreamRenderer (步骤 3)    gateway(未来)/web-panel
        解析 AguiEnvelope JSON         复用 AG-UI 官方 SDK
```

### 文件结构

```
src/shared/
├── schema/
│   ├── mod.rs                        ← 步骤 1：登记 pub mod agui;
│   └── agui.rs                       ← 步骤 1：AG-UI wire 事件类型（AguiEvent + AguiEnvelope + AguiOutcome）

src/agent/
├── provider/
│   └── stream_sink.rs                ← 步骤 2：RunState + translate() + RedisStreamSink 改造（NoopSink 不动）

src/cli/
└── repl.rs                           ← 步骤 3：StreamRenderer 解析 AguiEnvelope；render_stream_event 按 AG-UI 事件渲染

src/test/unit/
├── agui_schema.rs                    ← 步骤 1：AG-UI wire 序列化单测（新增）
├── agui_sink.rs                      ← 步骤 2：translate 翻译单测（新增）
└── repl_stream.rs                    ← 步骤 3：渲染单测更新（按 AguiEvent 重构）

spec/agent-contract.md                ← 步骤 4：流式事件章节替换为 AG-UI wire 契约
decisions/007-ag-ui-wire-format.md ← 步骤 5：决策建档（经 /mas-decision 技能执行）
```

---

## 步骤索引

| 步骤 | 文档 | 内容 | 依赖 |
|:----:|------|------|:----:|
| 1 | [01-agui-wire-types.md](./01-agui-wire-types.md) | AG-UI wire 类型定义（AguiEvent / AguiEnvelope）+ 序列化单测 | 无 |
| 2 | [02-sink-translation.md](./02-sink-translation.md) | RedisStreamSink 翻译层（RunState + translate + emit 改造）+ 翻译单测 | 步骤 1 |
| 3 | [03-cli-consumer.md](./03-cli-consumer.md) | CLI 消费端适配（StreamRenderer 解析 AguiEnvelope + render_stream_event 重写）+ 渲染单测更新 | 步骤 1 |
| 4 | [04-contract-sync.md](./04-contract-sync.md) | spec/agent-contract.md 流式章节替换为 AG-UI wire 契约 | 步骤 1、2、3 |
| 5 | [05-decision-archive.md](./05-decision-archive.md) | ADR-007 决策建档 + decisions/README.md 索引（经 /mas-decision） | 步骤 1~4 |
| 6 | [06-integration.md](./06-integration.md) | 集成验证：全量测试 + 依赖红线自检 + redis 载荷实测 | 步骤 1~5 |

---

## 依赖关系

```
步骤1  wire 类型（shared/schema/agui.rs + 序列化单测）
   │
   ├───────────────┬─────────────────────┐
   ▼               ▼                     ▼
步骤2  sink 翻译  步骤3  CLI 消费端       （无并行：2 依赖 1 的类型，3 依赖 1 的类型）
   │               │
   └───────┬───────┘
           ▼
     步骤4 契约同步（spec/agent-contract.md）
           │
           ▼
     步骤5 决策建档（ADR-007，经 /mas-decision）
           │
           ▼
     步骤6 集成验证
```

- **步骤 2 与步骤 3 可并行**：均只依赖步骤 1 的 wire 类型；步骤 3 不依赖步骤 2 的载荷（消费端与生产端各自独立改造，靠步骤 4 的映射表对齐）。
- 步骤 4 / 5 是文档同步，依赖前三步定稿的 wire 格式。
- 步骤 6 依赖全部前置步骤。

---

## 约定

- 依赖方向遵守 [ARCHITECTURE.md](../../ARCHITECTURE.md)：`agent → shared`；`shared/schema` 为叶子，`agui.rs` 只定义纯 DTO，**不得**引用 `stream.rs`（同层互不依赖红线）；内部事件 → AG-UI 的翻译逻辑放 agent 层 `stream_sink.rs`。
- 跨模块用绝对路径 import（`use crate::shared::schema::agui::...`），错误统一 `anyhow::Result`，日志用 `tracing`，注释中文。
- wire 字段遵循 AG-UI 官方命名（camelCase：`threadId` / `runId` / `messageId` / `toolCallId`），Rust 字段 snake_case + `#[serde(rename_all = "camelCase")]`。
- 测试归口 `src/test/unit/`（`rules/test-rule.md`），新文件必须在 `src/test/unit/mod.rs` 登记。
- 事件 type 用 AG-UI 官方 SCREAMING_SNAKE_CASE（`RUN_STARTED` / `TEXT_MESSAGE_START` / ...），全部选择**非弃用**事件（REASONING_* 而非 THINKING_*）。
- 决策红线：步骤 5 的 ADR-007 必须经 `/mas-decision` 建档（`rules/coding-rule.md` §11），mas-coding 阶段不得跳过。

---

## 与旧计划的边界

- 本计划是 [02-streaming-output](../02-streaming-output/README.md) 的**线上载荷格式演进**：02 建立的事件生产链路（Provider 流式消费、StreamEventSink trait、LoopEngine 集成）全部保留，仅替换 redis 载荷语法。
- 不做（Phase 2，单独决策）：Interrupt 审批、TOOL_CALL_RESULT、MESSAGES_SNAPSHOT / STATE_SNAPSHOT、ACTIVITY_*、REASONING_ENCRYPTED_VALUE、SSE/protobuf 出口。
