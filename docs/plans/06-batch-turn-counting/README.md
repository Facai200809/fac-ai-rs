# 06 批次轮次计数（batch + 相对 turn）实现计划

> 依据 [ADR-006：批次轮次计数（batch + 相对 turn）](../../../decisions/006-batch-turn-counting.md)。
> 约束来源（实现前必须先读）：
> - `.agents/rules/coding-rule.md` §1（依赖方向）、§4（Entity/DB 约定）、§10（agent 运行时边界）、§11（决策存档红线）、§12（行为契约同步）
> - [ARCHITECTURE.md](../../../ARCHITECTURE.md)（模块边界与依赖方向）
> - `spec/agent-contract.md` / `spec/database-contract.md` / `spec/migration-contract.md` / `spec/api-contract.md`（行为契约，本计划步骤 8 同步更新）

---

## 目标

引入 batch（批次）计数：**每次用户输入 batch +1、turn 归 0 重新递增**（ask_user 挂起恢复不再触发 batch 边界，ADR-006 修订 2026-08-11）；turn 语义由「会话级累计轮次」改为「batch 内相对轮次」，另以 `total_turns` 维持会话级累计语义（`chat_conversations.total_turns` 展示不变）。batch + turn 作为二维定位坐标贯穿消息、工具审计、快照、事件流与日志，支撑可观测跟踪。

验证命令：

```bash
cargo test -p mas -- unit::session:: unit::loop_engine:: unit::context:: unit::agent_store:: --nocapture
cargo test -p mas -- integration::checkpoint_smoke --nocapture
cargo run -- migration
bash .agents/skills/mas-selfcheck/scripts/selfcheck.sh --fast
```

---

## 架构总览（涉及文件）

```
src/
├── agent/
│   ├── session.rs                    ← [改] Budget 增加 batch / total_turns + start_batch()；Session::start_batch()；restore_from_snapshot 恢复新字段
│   ├── loop_engine.rs                ← [改] run()/resume() 输入边界触发 start_batch；dispatch_tools/execute_single_tool 携带 batch；CheckpointDelta 扩展
│   │                                    （修订：ask_user 恢复不再触发 start_batch）
│   ├── store.rs                      ← [改] ToolExecRecord/CheckpointDelta/CheckpointRestore 扩展；checkpoint()/load_checkpoint()/load_recent_messages() 适配 (batch, turn) 坐标
│   ├── context/builder.rs            ← [改] trim_to_window 按 (batch, turn) 复合 distinct 裁剪
│   ├── tool/（ToolContext）          ← [改] + batch 字段
│   ├── hook/（HookContext）          ← [改] + batch 字段
│   └── provider/
│       ├── trait.rs                  ← [改] StreamEventSink::set_turn → set_coord(batch, turn)
│       └── stream_sink.rs            ← [改] RedisStreamSink 原子保存 batch + turn；NoopSink 默认实现
├── shared/
│   ├── schema/chat.rs                ← [改] Message + batch；MessageRecord + batch；Conversation.total_turns 语义注释
│   └── schema/stream.rs              ← [改] StreamEventEnvelope + batch
├── shared/models/
│   ├── chat.rs                       ← [改] message Entity + batch 列
│   └── agent.rs                      ← [改] tool_execution + batch；run_snapshot + batch / total_turns
├── migration/
│   ├── m20260807_000002_batch_turn_counting.rs  ← [新] 三表加列 + 索引调整
│   └── mod.rs                        ← [改] 登记新迁移
├── cli/repl.rs                       ← [改] status / budget 展示 batch / turn / total_turns
└── test/
    ├── unit/session.rs               ← [改] Budget.start_batch 语义用例
    ├── unit/loop_engine.rs           ← [改] +跨输入 batch 递增、resume 不触发新 batch 用例
    ├── unit/context.rs               ← [改] +跨 batch 窗口裁剪用例
    ├── unit/agent_store.rs           ← [改] +checkpoint batch/total_turns 用例
    ├── unit/stream_event.rs          ← [改] +envelope batch 字段用例
    └── integration/checkpoint_smoke.rs ← [改] 断言适配 (batch, turn) 恢复
spec/
├── database-contract.md              ← [改] 表清单新列 / 索引清单调整
├── agent-contract.md                 ← [改] Budget 语义 / checkpoint 载荷 / 事件流坐标
├── migration-contract.md             ← [改] +m20260807_000002 清单
└── api-contract.md                   ← [改] MessageRecord.batch；total_turns 累计语义不变
```

---

## 步骤索引

| 步骤 | 文档 | 内容 | 依赖 | 优先级 |
|:----:|------|------|:----:|:----:|
| 1 | [01-budget-batch-counting.md](./01-budget-batch-counting.md) | 内存计数：Budget.batch / total_turns + start_batch()；Session / ToolContext / HookContext 扩展 | 无 | **P0** |
| 2 | [02-message-batch-coordinate.md](./02-message-batch-coordinate.md) | 消息坐标：Message.batch / MessageRecord.batch；trim_to_window 复合坐标裁剪 | 无 | **P0** |
| 3 | [03-db-migration.md](./03-db-migration.md) | 新迁移：chat_messages.batch / agent_tool_executions.batch / agent_run_snapshots.batch+total_turns + 索引；Entity 更新 | 无 | **P0** |
| 4 | [04-loop-engine-integration.md](./04-loop-engine-integration.md) | LoopEngine：run()/resume() 输入边界 start_batch；consume_and_replay / dispatch 携带 batch；CheckpointDelta 类型扩展 | 1、2 | **P0** |
| 5 | [05-store-checkpoint.md](./05-store-checkpoint.md) | store 适配：checkpoint() / load_checkpoint() / load_recent_messages() / save_* 写读 (batch, turn) 坐标 | 2、3、4 | **P0** |
| 6 | [06-observability-display.md](./06-observability-display.md) | 可观测展示：StreamEventSink.set_coord + envelope.batch；REPL status 展示 batch/turn/total_turns | 1、4 | P1 |
| 7 | [07-tests.md](./07-tests.md) | 测试：单元（session/loop_engine/context/agent_store/stream_event）+ 集成 checkpoint_smoke 适配 | 1-6 | **P0** |
| 8 | [08-contract-sync.md](./08-contract-sync.md) | 契约同步：database / agent / migration / api 四件套 | 3、5 | **P0** |
| 9 | [09-integration-verification.md](./09-integration-verification.md) | 集成验证：编译 + 全量测试 + 迁移 + selfcheck + 手工闭环 | 1-8 | **P0** |

---

## 依赖关系

```
步骤1 内存计数 ──┐
                 ├──▶ 步骤4 LoopEngine ──▶ 步骤5 Store ──▶ 步骤6 可观测展示 ──▶ 步骤7 测试 ──▶ 步骤9 验证
步骤2 消息坐标 ──┘         │                │
步骤3 DB 迁移 ─────────────┴──▶ 步骤5      │
步骤3 ──▶ 步骤8 契约同步 ───────────────────┴────────────────────────────┘
```

步骤 1 / 2 / 3 相互独立可并行；步骤 4 依赖 1、2；步骤 5 依赖 2、3、4；步骤 6 依赖 1、4；步骤 7 依赖 1-6；步骤 8 依赖 3、5；步骤 9 是汇聚点。

---

## 约定

- 依赖方向：`agent → shared`（`ARCHITECTURE.md` 红线）；本计划无新增跨层依赖
- 语义定义（ADR-006 落地，全局一致）：
  - `batch`：用户输入批次号，**从 1 起**（首次用户输入 = batch 1）；DB / API 用 `i32` / `Option<i32>`，内存用 `usize`
  - `turn`：**batch 内相对轮次**，0-based（沿用现有第一轮 turn=0 语义）
  - `total_turns`：会话级累计轮次（跨 batch），维持 `chat_conversations.total_turns` 既有累计语义
- 触发点（唯一两处）：`LoopEngine::run()` 收到非空 `user_input`；`LoopEngine::resume()` 恢复流程（run 内部按 `Waiting` 状态识别，`run("")` 不重复触发）
- 迁移：命名 `m{YYYYMMDD}_{6位序号}_{描述}.rs`，`Migrator::migrations()` 末尾追加（`migration-contract.md`）
- 测试：归口 `src/test/unit/`，断言必须覆盖 batch 递增 / turn 归零 / 恢复三要素（`test-rule.md`）
- 契约：步骤 8 的 spec 更新为 ADR-006 的确定性更新（新列 / 语义重定义），按 `mas-contract` 方法论直接更新，无需询问
- 注释中文；公开函数 `///` 文档注释；模块 `//!` 职责说明
- 兼容性：旧数据 `batch = NULL / 0` 视为 batch 1（推导边界见步骤 5 设计要点）；`Budget::is_within()` 预算熔断逻辑零改动
