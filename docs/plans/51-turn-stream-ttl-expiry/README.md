# 51-turn-stream-ttl-expiry 实现计划

> 依据 [ADR-051](../../../decisions/051-turn-stream-ttl-expiry.md)：turn 事件流由「turn 落库后立即 DEL」改为「turn 落库后置 60s TTL 自然过期 + turn 切换前 DEL 重建」，根治实时链路吞 tool-call-result / tool-call-end。

## 目标

让 agent 在 turn 落库后**不再立即 `DEL` 单 turn 事件流**，而是置短 TTL（60s）让流自然过期，给 gateway 非阻塞 XREAD 轮询留出读走 turn 末尾收尾事件（`tool-call-result` / `tool-call-end`）的时间窗口；并通过「新 turn 首事件前 DEL 重建」隔离已结束 turn 与新 turn，避免 TTL 被 XADD 续期、导致混流与过期失效。

**验证命令**：`cargo build && cargo test`

## 架构总览（最终文件结构）

```
src/
├── shared/redis/
│   └── turn_stream.rs        ← 原语：新增短过期置位 set_expire；turn 坐标判定辅助
├── agent/
│   ├── provider/stream_sink.rs ← turn 边界感知：turn_end 置 60s TTL；新 turn 首 XADD 前 DEL 旧流
│   └── loop_engine.rs        ← change：persist_step 后清流挂点语义不变（由 DEL 改 agent 内部置 TTL）
├── gateway/
│   └── service/sse.rs        ← 补发/实时读流逻辑不变（TTL 过期后流自动消失，读空即跳过）
src/test/                       ← 测试归口（turn_stream 原语 / stream_sink turn 生命周期）
docs/plans/51-turn-stream-ttl-expiry/README.md ← 本文
decisions/051-.../ADR-051.md   ← 已建档
spec/api-contract.md            ← 补发行为契约补充「60s 保留期混流」语义
```

## 步骤索引表

| # | 文件 | 摘要 | 依赖 |
|---|------|------|------|
| 01 | `01-turn-stream-ttl-primitives.md` | turn_stream 新增 `set_expire`（置流 TTL）；提取 turn 坐标解析辅助 | 无 |
| 02 | `02-agent-turn-boundary-expire.md` | stream_sink：turn_end 清流由 DEL 改置 60s TTL；新 turn 首事件前 DEL 重建 | 01 |
| 03 | `03-gateway-unchanged-verify.md` | gateway sse 读流/补发逻辑零改动核对；TTL 过期阅读径验证 | 02 |
| 04 | `04-contract-and-tests.md` | api-contract 补充混流语义 + 测试归口 src/test | 01, 02, 03 |

## 依赖关系图

```
01 turn-stream-ttl-primitives
        │
        └────► 02 agent-turn-boundary-expire ──► 03 gateway-unchanged-verify ─┐
                                                                              └─► 04 contract-and-tests
```

- `01` 无依赖，可独立先行；
- `02` 依赖 `01`；`03` 依赖 `02`（gateway 行为验证需 agent 侧已改完）；
- `04` 依赖前三步全部落定。

## 约定

- **依赖方向**：`shared/redis` 只依赖 `shared/config`；`agent → shared`；`gateway → shared`。跨模块一律绝对路径 `use crate::...`。
- **import 可见性**：新增子模块在 `shared/redis/mod.rs` 登记；内部不 `pub`。
- **错误处理**：`anyhow::Result<T>`；Redis 命令失败可 warn 不中断（event_sink 尽力而为，沿用既有 `clear_current_turn` 的 `?` 传播语义）。
- **注释**：中文，`///` 文档注释。
- **测试归口**：`src/test/`，不得散落业务源码（test-rule §1 红线）。
- **持久化红线**：DB 写入仍唯一经 `ConversationContext::checkpoint()`；TTL / DEL 均属 Redis 写，不触碰 checkpoint 事务。
- **AG-UI 合规**：不新增 wire type；事件仍带 `turn` / `sequence` 坐标（供混流过滤）。
- **多实例**：实时沿用独立 XREAD（广播），**禁 XREADGROUP**（ADR-049 不变）。