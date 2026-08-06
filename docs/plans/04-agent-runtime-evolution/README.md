# 04 Agent 运行时演进重构（生产化边界）实现计划

> 依据 [tirea-vs-mas-master-loop-对比与重构分析](../../research/tirea-vs-mas-master-loop-对比与重构分析.md) 的**方案 C：移植思想（参考但不依赖）**。
> 约束来源（本计划的前置依据，实现前必须先读）：
> - `.agents/rules/coding-rule.md` §10（Agent 运行时边界红线）
> - [ARCHITECTURE.md](../../ARCHITECTURE.md)（模块边界与依赖方向）
> - `spec/agent-contract.md` / `spec/database-contract.md` / `spec/migration-contract.md`（行为契约，已随本方案同步更新）

---

## 目标

在不重写现有 LoopEngine 的前提下，把 Tirea/Awaken 的生产化边界逐步移植进来，将 loop 从"v0.1 内核"升级为"生产级内核"：

1. **事务性 checkpoint**：run 快照 + 本轮消息 + 工具审计 + 会话状态单事务落盘；崩溃后可恢复执行现场（轮次/成本/状态）。
2. **HITL 挂起/恢复**：`ask_user` 从"一次性问完"升级为"挂起等待决策，决策到达后恢复继续"。
3. **推理相位注入 + ToolGate 三级拦截 + 写入口收口**：推理前后可注入 hook；工具拦截按 Block > Suspend > SetResult 合并；运行时持久化收敛到唯一 `checkpoint()` 入口。

验证命令（每步完成后）：

```bash
cargo test -p mas -- unit::loop_engine:: --nocapture
cargo test -p mas -- unit::session:: --nocapture
cargo test -p mas -- unit::agent_store:: --nocapture
cargo run -- mas agent run --conversation-id <id> "问题"
```

---

## 架构总览（最终文件结构）

> 目录组织原则：**用文件夹归类，拒绝散乱文件**；新增能力挂在现有模块内，不新建顶层目录。

```
src/
├── agent/
│   ├── loop_engine.rs                ← [改] 恢复逻辑 + StepEnd checkpoint + 相位注入 + 挂起检测
│   ├── session.rs                    ← [改] RunStatus + SuspendedCall + restore_from_snapshot
│   ├── store.rs                      ← [改] checkpoint()/load_checkpoint()/决策读写（唯一写入口）
│   ├── mod.rs                        ← [改] resume_loop 入口
│   ├── hook/
│   │   ├── trait.rs                  ← [改] HookPoint +Before/AfterInference；HookDecision +Suspend/SetResult
│   │   └── mod.rs                    ← [改] 决策收集合并（优先级）、相位注入派发
│   ├── provider/
│   │   └── trait.rs                  ← [改] InferenceRequest（可修改的请求视图）
│   └── tool/
│       ├── trait.rs                  ← [改] ToolResult +suspended 字段 + suspend()
│       └── builtin/control.rs        ← [改] ask_user 挂起化
├── shared/
│   ├── db/operator.rs                ← [改] +begin()（事务辅助）
│   ├── models/agent.rs               ← [改] +run_snapshot / +resume_decision Entity
│   └── schema/agent.rs               ← [改] +RunSnapshotDTO / +ResumeDecisionDTO（如需要）
├── migration/
│   ├── m20260806_000001_run_snapshots.rs      ← [新] agent_run_snapshots 建表 + 索引
│   ├── m20260806_000002_resume_decisions.rs   ← [新] agent_resume_decisions 建表 + 索引
│   └── mod.rs                        ← [改] 登记两个新迁移
└── test/unit/                        ← [改] 各步骤对应测试文件
```

> 关键约束（来自 `coding-rule.md` §10）：所有新增 Entity 用 `entity_base_with_tenant!` 宏；运行时写入口仅 `ConversationContext::checkpoint()`；依赖方向 `agent → shared` 不变。

---

## 步骤索引

| 步骤 | 文档 | 内容 | 依赖 | 优先级 |
|:----:|------|------|:----:|:----:|
| 1 | [01-run-snapshot-model.md](./01-run-snapshot-model.md) | `agent_run_snapshots` 表 + Entity + 迁移 m000001 | 无 | **P0** |
| 2 | [02-store-checkpoint.md](./02-store-checkpoint.md) | `operator::begin` 事务辅助 + `ConversationContext::checkpoint()/load_checkpoint()` | 步骤 1 | **P0** |
| 3 | [03-loop-checkpoint-integration.md](./03-loop-checkpoint-integration.md) | LoopEngine 恢复 + StepEnd 统一 checkpoint（CheckpointDelta 组装） | 步骤 1、2 | **P0** |
| 4 | [04-suspend-state-model.md](./04-suspend-state-model.md) | Session RunStatus/SuspendedCall + ToolResult.suspend + ask_user 挂起化 + LoopOutcome::Suspended | 步骤 1 | **P0** |
| 5 | [05-resume-flow.md](./05-resume-flow.md) | `agent_resume_decisions` 表（迁移 m000002）+ resume_loop + 恢复 replay | 步骤 4、2 | **P0** |
| 6 | [06-phase-injection.md](./06-phase-injection.md) | HookPoint Before/AfterInference + InferenceRequest + LoopEngine 接线 | 无 | P1 |
| 7 | [07-toolgate-interception.md](./07-toolgate-interception.md) | HookDecision Suspend/SetResult + 优先级合并（Block>Suspend>SetResult>Modify>Allow） | 步骤 5、6 | P1 |
| 8 | [08-write-entry-consolidation.md](./08-write-entry-consolidation.md) | 写入口收口（删散落调用）+ 集成验证（全量测试 + 手工闭环） | 步骤 3、5、6、7 | P1 |

---

## 依赖关系

```
步骤1  run 快照模型
  ├──▶ 步骤2 store checkpoint（唯一写入口雏形）
  │        └──▶ 步骤3 LoopEngine 集成（恢复 + StepEnd 提交）
  └──▶ 步骤4 挂起状态模型
            └──▶ 步骤5 resume 流程（决策表 + 恢复 replay）
                    └──▶ 步骤7 ToolGate 拦截（Suspend 决策联动）
步骤6 相位注入（独立，无前置）
  │
  └──▶ 步骤8 写入口收口 + 集成验证 ◀── 步骤3 + 步骤5 + 步骤7
```

步骤 1/4/6 相互独立可并行；步骤 2 依赖 1；步骤 3 依赖 2；步骤 5 依赖 4（+2 的持久化基座）；步骤 7 依赖 5 与 6 的接口；步骤 8 是汇聚点。

---

## 约定

- 依赖方向：`agent → shared`（`ARCHITECTURE.md` 红线）；跨模块绝对路径 `use crate::xxx`
- 错误处理：`anyhow::Result`，`?` 传播；运行时写入口仅 `checkpoint()`（`coding-rule.md` §10.1）
- 新增表 Entity：`entity_base_with_tenant!`（`models/base.rs`），固定四字段由宏自动管理
- 迁移：命名 `m{YYYYMMDD}_{6位序号}_{描述}.rs`，`Migrator::migrations()` 末尾追加（`migration-contract.md`）
- 测试：归口 `src/test/unit/`，运行时边界用例（事务回滚/挂起恢复/决策优先级/相位注入）必须覆盖（`test-rule.md` §3）
- 注释中文；公开函数 `///` 文档注释；模块 `//!` 职责说明
- 兼容性：纯内存模式（`conversation_id = None`）行为保持现状（挂起可降级为文本返回）；现有 `Hook`/`Tool`/`LlmProvider` trait 新增方法带默认实现，向后兼容
