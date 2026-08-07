# 步骤 3：DB 迁移与 Entity 更新

> 文件：`src/migration/m20260807_000002_batch_turn_counting.rs`、`src/migration/mod.rs`、`src/shared/models/chat.rs`、`src/shared/models/agent.rs`
> 依赖：无

---

## 目标

新增迁移为三张表加 batch 相关列并调整索引：`chat_messages.batch`、`agent_tool_executions.batch`、`agent_run_snapshots.batch` + `total_turns`；同步更新 Entity 定义，为步骤 5 的 store 适配提供列。

---

## 模块结构

```
src/migration/
├── m20260807_000002_batch_turn_counting.rs  ← [新] 三表加列 + 索引调整
└── mod.rs                                   ← [改] 登记新迁移（migrations() 末尾追加）
src/shared/models/
├── chat.rs                                  ← [改] message Entity + batch 列
└── agent.rs                                 ← [改] tool_execution + batch；run_snapshot + batch / total_turns
```

---

## 核心定义

### 迁移（伪代码）

```rust
//! 增量迁移：batch 轮次计数（ADR-006）——三表加 batch 列，快照另加 total_turns。
//!
//! down() 回滚：删除新列、恢复原索引。

pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 1. chat_messages 加 batch（存量消息 batch 为空 = 旧数据，视为 batch 1）
        alter_table("chat_messages")
            .add_column(ColumnDef::new(Alias::new("batch")).integer().null())   // 与 turn 一致可空

        // 2. agent_tool_executions 加 batch（存量数据默认 0 = 未划分批次）
        alter_table("agent_tool_executions")
            .add_column(ColumnDef::new(Alias::new("batch")).integer().not_null().default(0))

        // 3. agent_run_snapshots 加 batch + total_turns（存量默认 0）
        alter_table("agent_run_snapshots")
            .add_column(ColumnDef::new(Alias::new("batch")).integer().not_null().default(0))
            .add_column(ColumnDef::new(Alias::new("total_turns")).integer().not_null().default(0))

        // 4. 索引：agent_tool_executions 复合索引 idx_tool_exec_conv_turn（(conversation_id, turn)）
        //    → (conversation_id, batch, turn)（可观测查询按 batch 过滤 + 窗口按 batch 排序）
        drop_index("idx_tool_exec_conv_turn")          // 既有复合索引（m20260804_000001 创建），替换为含 batch 版本
        create_index("idx_tool_exec_conv_batch_turn",
            ("conversation_id", "batch", "turn"))
        // 注：idx_tool_exec_conv（conversation_id 单列）保留不动
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 删除三表新列 + 恢复原复合索引（对称回滚）
    }
}
```

### Entity（宏字段增量）

```rust
// shared/models/chat.rs
pub mod message {
    entity_base_with_tenant!("chat_messages", {
        conversation_id: i64,
        role: String,
        content: Json,
        token_count: Option<i32>,
        /// 所属批次（1 起；NULL = 旧数据 / 未关联）
        batch: Option<i32>,   // [新]
        turn: Option<i32>,
    });
}

// shared/models/agent.rs
pub mod tool_execution {
    entity_base_with_tenant!("agent_tool_executions", {
        conversation_id: i64,
        /// 所属批次（1 起；0 = 旧数据未划分）
        batch: i32,           // [新]
        turn: i32,
        /* 其余字段不变 */
    });
}

pub mod run_snapshot {
    entity_base_with_tenant!("agent_run_snapshots", {
        conversation_id: i64,
        status: String,
        /// 当前批次（1 起；0 = 旧快照）
        batch: i32,           // [新]
        /// batch 内相对轮次
        turn: i32,
        /// 会话级累计轮次
        total_turns: i32,     // [新]
        cost_usd: f64,
        state: Option<Json>,
    });
}
```

---

## 调用关系

```
migration/mod.rs ──▶ Migrator::migrations() 追加 m20260807_000002
models/chat.rs ──▶ store.rs checkpoint() 消息写 batch 列（步骤 5）
models/agent.rs ──▶ store.rs 审计写 batch / 快照 upsert 写 batch + total_turns（步骤 5）
```

---

## 设计要点

1. **三表 batch 列默认值不一致的原因**：`chat_messages.batch` 为可空（与 `turn` 对齐，None = 未关联批次，系统消息与旧数据天然兼容）；`agent_tool_executions.batch` 与 `agent_run_snapshots.batch` 为 NOT NULL DEFAULT 0（审计与快照每行必有归属，0 表达「旧数据未划分批次」，读取端归一化为 batch 1）。
2. **`turn` 列不改名**：语义从「会话级累计」变为「batch 内相对」，列名沿用 `turn`（迁移成本最小，数据库契约同步改语义描述即可）；新增 `batch` 列提供区分维度。
3. **`run_snapshot.total_turns` 必须独立成列**：快照是崩溃恢复的执行现场，恢复时 `Budget.total_turns`（累计）无法从 batch/turn 推导，必须随快照持久化（对齐 ADR-006「旧快照可从消息历史推导 batch 边界」的缓解措施：新快照直接显式存储，不依赖推导）。
4. **索引调整**：`agent_tool_executions` 原 `(conversation_id, turn)` 复合索引升级为 `(conversation_id, batch, turn)`——可观测查询（按 conversation + batch 过滤执行轨迹）与窗口加载（按 batch, turn 排序）都受益；`chat_messages` 查询先按 conversation_id 过滤，既有索引不变。
5. **迁移注册顺序**：`migrations()` 末尾追加，编号 `m20260807_000002`（当日已有 `000001_unlimited_turns_default`），保持 `migration-contract.md` 的追加式编号约定。
