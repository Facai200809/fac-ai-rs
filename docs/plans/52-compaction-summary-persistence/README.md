# 52：上下文摘要压缩的持久化与重建恢复机制

> 依据：ADR-052（`decisions/052-context-summary-persistence.md`）

## 目标

将 LLM 摘要压缩的结果**落库留档**，并把压缩点作为重建的分水岭：重建时优先用最后一条摘要承接历史，只从压缩点之后的完整轮次拉取真实消息，根治"进程重启后全量重建、压缩收益丢失、重复压缩、长序列同毫秒错序 400"。

**验证命令**：`cargo check`、`cargo test --lib`、新增集成测试在 `integration/mod.rs` 登记后 `cargo test`。

## 架构总览

```
src/
├── agent/
│   ├── store.rs                    ← 摘要落库(同事务) / 读最后一条 / 重建分界 / CheckpointRestore.summary
│   ├── session.rs                  ← restore 恢复 compaction_summary(取代置 None)
│   ├── loop_engine.rs              ← maybe_compact 返回 did_compact;persist_step 增 summary;塞入 CheckpointDelta
│   └── context/
│       ├── compactor.rs            ← compact_history 增 prior_summary(修复二次压缩丢摘要)
│       └── builder.rs              ← (核对)compaction_summary 注入 system,无需改
├── shared/models/chat.rs           ← 新增 compaction_summary 实体(entity_base_with_tenant!)
├── migration/                      ← 新 migration:建 chat_compaction_summaries 表 + 索引
└── (spec) database-contract.md     ← 登记新表 + 索引
    (spec) agent-contract.md        ← 恢复语义:摘要恢复 + checkpoint 载荷
```

## 步骤索引表

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 01 | `01-migration-and-entity.md` | 新表 `chat_compaction_summaries`：entity + migration + contract 登记 | 无 |
| 02 | `02-store-persist-and-read.md` | `CheckpointDelta.summary` 落库(同事务)、`load_last_summary`、`CheckpointRestore.summary` | 01 |
| 03 | `03-compactor-continuity.md` | `compact_history` 增 `prior_summary` 纳入序列化，修复二次压缩丢摘要 | 无(纯逻辑) |
| 04 | `04-loop-engine-wiring.md` | `maybe_compact` 返回 bool、`persist_step` 加 summary 参、全量调用点同步 | 02,03 |
| 05 | `05-load-recent-cutoff.md` | `load_recent_messages` 增 cutoff 分界 + `load_checkpoint` 接摘要 | 02 |
| 06 | `06-session-restore.md` | `restore_from_snapshot` 恢复 `compaction_summary` 取代置 None | 05,02 |
| 07 | `07-contract-sync.md` | 同步 database-contract / agent-contract / ARCHITECTURE | 01–06 |
| 08 | `08-regression-tests.md` | 分界排序、摘要落库/读取、二次压缩、restore 注入；集成登记 | 02–06 |

## 依赖关系图

```
01 → 02 ┬→ 03(可并行) → 04 ──────────┐
        │                            ├→ 06 → 07
        ├→ 05 →──────────────────────┘      │
        └←────────────────────────── 08 (回归,依赖 02-06)
```

- 可并行：`03` 与 `02`/`05` 无强依赖，可与 `04` 并行开发。
- 核心汇聚点靠后：`04`(接线) 依赖 `02`+`03`；`07`(契约)依赖全部逻辑步。

## 约定

- 依赖方向：新表实体在 `shared/models`(多租户宏)，store/session/loop 在 `agent` 层 `use crate::shared::models::chat::compaction_summary`（`agent → shared` 合法）。
- import 一律绝对路径；新增 `.rs` 子模块必须在对应 `mod.rs` 登记。
- 摘要写入必须走 `checkpoint()` 唯一写入口，禁止在循环内散落直调。
- 注释与步骤文档使用中文；伪代码用 Rust 语法，函数体 `{ ... }` 占位。