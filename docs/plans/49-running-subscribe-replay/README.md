# 49-running-subscribe-replay 实现计划

> 依据 ADR-049「运行态订阅补发消息」，修复前端刷新/点开正在运行的会话时无法接续的问题。

## 目标

将 Redis 事件通道从 pub/sub 升级为**统一 Redis Stream（单 turn 事件流）**：agent 把 AG-UI 事件 XADD 进当前进行中 turn 的 stream；gateway 在 `GET /chat/stream` 订阅建立时，对 **running** 会话补发一条 `RUN_STARTED`（必发边界事件，runId 与实时一致），若该 turn 还有未落盘 delta 则按序**原样重放**，随后 XREAD 切实时增量；**已落盘的历史消息由前端走 REST 拉取，不补发**（不发 `MESSAGES_SNAPSHOT`）。非 running 会话不补发。

**验证命令**：`cargo build && cargo test`

## 架构总览（最终文件结构）

```
src/
├── shared/redis/
│   ├── mod.rs                       ← 登记 turn_stream 模块
│   └── turn_stream.rs               ← 【新】Stream 原语：key 命名 / xadd / xrange / xread_block / del / exists / run_meta / TTL
├── agent/
│   ├── provider/stream_sink.rs      ← 事件翻译出口：PUBLISH → XADD 进 turn stream；StreamStart 时写 run_meta
│   └── loop_engine.rs               ← turn 生命周期挂点：turn end(persist_step 落库后) 删流、会话停止删流
├── gateway/
│   └── service/sse.rs               ← 订阅桥改造：running 判定 + RUN_STARTED 必发 + 重放 + XREAD 实时
src/test/                             ← 测试归口（桥接原语 / 生命周期 / 订阅补发）
spec/api-contract.md                  ← SSE 补发行为契约
```

## 步骤索引表

| # | 文件 | 摘要 | 依赖 |
|---|------|------|------|
| 01 | `01-shared-redis-stream-primitives.md` | shared/redis 新增 turn_stream Stream 原语（key 命名、xadd、xrange、xread_block、del、exists、run_meta、TTL） | 无 |
| 02 | `02-agent-event-publish-xadd.md` | agent 事件出口改 XADD 进 turn stream；StreamStart 分配 runId 时写 run_meta | 01 |
| 03 | `03-agent-turn-lifecycle.md` | loop_engine turn 生命周期挂点：turn end 落库后删流、会话停止删流、run_meta 清理 + TTL | 02 |
| 04 | `04-gateway-subscribe-resync.md` | gateway sse 桥改造：running 判定 + RUN_STARTED 必发 + 重放未落盘 + XREAD 实时 | 01 |
| 05 | `05-contract-and-tests.md` | 行为契约（api-contract）更新 + 测试归口 src/test | 03, 04 |

## 依赖关系图

```
01 shared-redis-stream-primitives
        │
        ├──────────────► 02 agent-event-publish-xadd ──► 03 agent-turn-lifecycle ─┐
        │                                                                          │
        └──────────────► 04 gateway-subscribe-resync ──────────────────────────────┴─► 05 contract-and-tests
```

- `02` 与 `04` 均只依赖 `01`，**可并行**；
- `03` 依赖 `02`（事件已能 XADD 才有删流对象）；
- `05` 依赖 `03` + `04`（全部行为落定后再定契约与测试）。

## 约定

- **依赖方向**：`shared/redis` 只依赖 `shared/config`；`agent → shared`；`gateway → shared`。跨模块一律绝对路径 `use crate::...`。
- **import 可见性**：新增子模块在 `shared/redis/mod.rs` 登记；内部不 `pub`。
- **错误处理**：`anyhow::Result<T>`；redis 命令失败可 warn 不中断（bridge 尽力而为）。
- **注释**：中文，`///` 文档注释。
- **测试归口**：`src/test/`，不得散落业务源码。
- **持久化红线**：DB 写入仍唯一经 `ConversationContext::checkpoint()`（loop_engine）；本次的 turn stream / run_meta 属 **Redis 写**，不属于 DB checkpoint，挂点须放在 `persist_step` 落库**之后**。
- **AG-UI 合规**（coding-rule §13）：补发的 `RUN_STARTED` 与重放的 delta 均为既有已产出事件，不新增 wire type；扩展字段 camelCase。`RUN_STARTED` 为必发边界事件，运行态订阅必须补发。
- **多实例**：实时用独立 XREAD（广播），**禁 XREADGROUP**。

## 关键驱动事实（编码前复核）

- `EnvelopeMeta{ conversation_id: i64, session_id: String, turn: usize, sequence: u64 }`；事件最终编码为 `AguiEnvelope`（AG-UI JSON）。
- `stream_channel(conversation_id) = "agent:stream:{id}"` 现为 pub/sub channel 命名，turn_stream 沿用为 **stream key**（turn 级存在性）。
- 每个 turn 走到 `persist_step`（StepEnd checkpoint）即落库——即"未落盘"边界 = 当前进行中 turn，turn end 删流安全。
- 运行态判定：`conversation.status == "running"`（gateway 侧查询，排除 waiting）。
- `run_id` 由 agent 在首轮 `StreamStart` 分配并存于 `RunState.run_id`；需同步写入 run_meta（`agent:runmeta:{conversation_id}`）供 gateway 补发 `RUN_STARTED` 取用。