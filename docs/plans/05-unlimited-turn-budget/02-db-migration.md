# 步骤 2：DB 迁移——`chat_conversations.max_turns` 默认值 50 → 0

> 文件：`src/migration/m20260807_000001_unlimited_turns_default.rs` / `src/migration/mod.rs`
> 依赖：无（可与步骤 1 并行）

---

## 目标

新建增量迁移，将 `chat_conversations.max_turns` 列的数据库默认值从 50 改为 0，使新建 conversation 默认无轮次限制；存量行数据不动。

---

## 模块结构

```
src/migration/
├── m20260807_000001_unlimited_turns_default.rs  ← [新] ALTER COLUMN SET DEFAULT 0
└── mod.rs                                       ← [改] pub mod 登记 + migrations() 末尾追加
```

---

## 核心定义

```rust
// src/migration/m20260807_000001_unlimited_turns_default.rs
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 默认值 50 → 0（无限制，ADR-005）；存量行值不变
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("chat_conversations"))
                    .modify_column(
                        ColumnDef::new(Alias::new("max_turns"))
                            .integer()
                            .not_null()
                            .default(0),
                    )
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 回滚：恢复默认值 50
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("chat_conversations"))
                    .modify_column(
                        ColumnDef::new(Alias::new("max_turns"))
                            .integer()
                            .not_null()
                            .default(50),
                    )
                    .to_owned(),
            )
            .await?;
        Ok(())
    }
}
```

```rust
// src/migration/mod.rs
pub mod m20260807_000001_unlimited_turns_default;  // ← 追加声明

// Migrator::migrations() 末尾追加：
Box::new(m20260807_000001_unlimited_turns_default::Migration),
```

---

## 调用关系

```
migration/mod.rs Migrator::migrations()
        │ 追加注册
        ▼
m20260807_000001_unlimited_turns_default
        │ up()
        ▼
ALTER TABLE chat_conversations ALTER COLUMN max_turns SET DEFAULT 0
        │
        ▼
新建 conversation（INSERT 未显式给 max_turns）→ 默认 0 = 无限制
```

---

## 设计要点

1. **用 `modify_column` 而非裸 SQL**：`SET DEFAULT` 无需 `USING` 子句，sea-query 的 `alter_table` 可表达；`ColumnDef::default(0)` 生成 `DEFAULT 0`，`not_null()` 保持 `NOT NULL` 约束不丢。
2. **只改默认值，不动存量行**：ADR-005 语义是「默认无限制」，存量 conversation 保留其建会话时的显式值（含隐式 50），避免数据迁移把用户显式配置一并冲掉；如后续需要将存量 50 视为隐式默认再做独立数据迁移，不在本计划范围。
3. **Entity / DTO 不动**：`max_turns` 列仍存在（`models/chat.rs`、`schema/chat.rs`），仅列默认值变化，Entity 声明与迁移一致（`migration-contract.md` §6）。
4. **REPL 创建路径自动生效**：`cli/repl.rs:353` 建会话用 `Set(cfg.agent.max_turns)`（配置默认 0），与列默认值双保险一致。
