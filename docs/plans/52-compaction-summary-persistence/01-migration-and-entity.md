# 步骤 01：新表 `chat_compaction_summaries`(entity + migration + contract)

> 文件：`src/shared/models/chat.rs`、`src/migration/`、`spec/database-contract.md`
> 依赖：无

---

## 目标

落库压缩摘要与压缩点坐标 `(batch, turn)`，支持多次压缩留档、重建取最后一条。完成实体定义、建表迁移、行为契约登记。

## 模块结构

```
src/
├── shared/models/chat.rs            ← 追加 compaction_summary 实体
├── migration/{新文件}.rs            ← 建表 + 索引 + 反向 drop
│   └── mod.rs                       ← 挂载新 migration(按编号递增)
└── spec/database-contract.md        ← §4 表清单追加 + §上索引追加
```

## 核心定义

在 `shared/models/chat.rs` 追加一个子模块（复用 `entity_base_with_tenant!` 宏，自动带 tenant_id + 四时间戳字段）：

```rust
pub mod compaction_summary {
    use crate::shared::models::base::entity_base_with_tenant;

    // 表：chat_compaction_summaries
    // 每 (conversation_id, batch, turn) 一条；多轮压缩分别留档，重建取最后一条(按 batch/turn/id 降序)
    entity_base_with_tenant!("chat_compaction_summaries", {
        conversation_id: i64,
        /// 压缩点批次（触发压缩那一轮的 batch）
        batch: i32,
        /// 压缩点轮次（触发压缩那一轮的 turn）
        turn: i32,
        /// 摘要文本（LLM 压缩产物）
        summary: String,
    });
}
```

migration：新建版本化迁移（沿用 `src/migration` 现有模式与命名，如 `m20260915_000001_xxx`）：

```rust
// 建表 chat_compaction_summaries:
//   id BIGINT PK、tenant_id、conversation_id、batch、turn、summary TEXT、
//   created_at / updated_at / deleted_at(BIGINT,软删)
// 索引：
//   idx_compaction_summaries_conv        (conversation_id)
//   uq_compaction_summaries_conv_turn    (conversation_id, batch, turn)  UNIQUE
```

## 调用关系

```
migration(建表) → shared/models/chat.rs(实体) → spec/database-contract.md(登记)
```

## 设计要点

1. 独立表而非塞进 `agent_run_snapshots.state`：快照每会话仅一份（upsert），无法承载多次压缩留档；独立表支持"重建取最后一条摘要"且与消息/快照解耦（对照 ADR-052 放弃方案）。
2. `(conversation_id, batch, turn)` 唯一：同一次压缩坐标唯一，天然幂等防重；多轮压缩坐标单调递增不冲突。
3. 多租户宏：对齐 `chat_messages` / `agent_run_snapshots`，会话域数据统一租户隔离。
4. 软删对齐：查询必须过滤 `deleted_at IS NULL`（database-contract §3）。
5. contract 登记：在 §4 表清单与索引清单各追加一行（摘要坐标与文本、唯一索引），供 selfcheck 确定性校验。