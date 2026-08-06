# 步骤 1：Run 快照数据模型

> 文件：`src/migration/m20260806_000001_run_snapshots.rs` + `src/shared/models/agent.rs` + `src/migration/mod.rs`
> 依赖：无
> 对应契约：`database-contract.md` §5（`agent_run_snapshots` 表）、`migration-contract.md` §4（m20260806_000001）

---

## 目标

新建 `agent_run_snapshots` 表：每 conversation 一份最新 run 快照（status / turn / cost_usd / state），作为事务性 checkpoint 的落盘点。

## 模块结构

```
src/
├── migration/
│   ├── m20260806_000001_run_snapshots.rs   ← [新] 建表 + 索引
│   └── mod.rs                              ← [改] Migrator::migrations() 末尾登记
└── shared/models/agent.rs                  ← [改] +run_snapshot Entity（entity_base_with_tenant!）
```

## 核心定义

```rust
// ── shared/models/agent.rs ──

/// agent_run_snapshots 表——每 conversation 一份最新 run 快照
pub mod run_snapshot {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_run_snapshots", {
        conversation_id: i64,
        status: String,                    // running | waiting | completed | budget_exhausted | error
        turn: i32,                         // 已执行轮次（Budget.turns）
        cost_usd: f64,                     // 已消耗成本（Budget.cost_usd）
        state: Option<Json>,               // 扩展状态（步骤 4 存 suspended_calls 等）
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::chat::conversation::Entity",
            from = "Column::ConversationId",
            to = "crate::shared::models::chat::conversation::Column::Id"
        )]
        Conversation,
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}
```

```rust
// ── migration/m20260806_000001_run_snapshots.rs ──
// 建表（entity_base_with_tenant 四固定字段 + 业务字段）+ 索引：
//   idx_run_snap_conv ON agent_run_snapshots (conversation_id)
// down() 按反序 DROP TABLE
```

## 调用关系

```
migration/mod.rs ──▶ Migrator::migrations() 末尾追加 m20260806_000001
models/agent.rs ──▶ run_snapshot Entity（步骤 2 的 ConversationContext 使用）
```

## 设计要点

1. **每 conversation 一行最新快照**：以 `conversation_id` 为逻辑唯一键 upsert；历史快照通过软删保留审计价值。不做 DB 唯一约束，由 store 层保证（步骤 2）。
2. **`state` 用 JSONB**：挂起调用清单、未来扩展（前台工具、审批上下文）都放这里，避免反复加列。
3. **复用 `entity_base_with_tenant!`**：多租户 + 四固定字段 + 雪花 ID 自动管理，遵守 `coding-rule.md` §4 / `database-contract.md` §2/§4。
4. **迁移命名**：`m20260806_000001_run_snapshots.rs`，遵守 `migration-contract.md` §3 命名规范；登记到 `migrations()` 列表末尾。
