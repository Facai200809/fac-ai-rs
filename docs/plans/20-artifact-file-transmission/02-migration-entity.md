# 步骤 2：DB 迁移（chat_conversations.artifact_paths text[]）

> 文件：`src/migration/m20260816_000001_artifact_paths.rs`（新文件）、`src/migration/mod.rs`
> 依赖：[步骤 1](./01-shared-types.md)（entity 字段 `artifact_paths: Vec<String>` 与 sea-orm `postgres-array` feature 已就位）
> 决策依据：ADR-028 决策 2（conversations 表新增 `artifact_paths text[]` 列，会话级产物路径索引）

---

## 目标

为 `chat_conversations` 表新增 `artifact_paths text[]` 列（默认空数组 NOT NULL）并注册进 `Migrator`——让步骤 1 声明的 entity 字段在数据库层真正落地（ADR-028 决策 2）。entity / DTO / feature 已在步骤 1 完成，本步骤**只做迁移**，不触碰任何类型定义。

---

## 模块结构

```
src/migration/
├── m20260816_000001_artifact_paths.rs        ← ALTER TABLE chat_conversations ADD COLUMN
└── mod.rs                                    ← Migrator::migrations 注册
```

---

## 核心定义

### 1. 迁移（m20260816_000001_artifact_paths.rs）

```rust
/// 增量迁移：chat_conversations 新增 artifact_paths text[]（会话级产物路径索引，ADR-028 决策 2）
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 采用原生 SQL（PG 数组字面量默认值经 sea-orm-migration builder 表达不稳，
        // 原生 SQL 语义最确定）：
        // ALTER TABLE chat_conversations
        //   ADD COLUMN artifact_paths text[] NOT NULL DEFAULT '{}'::text[]
        manager
            .get_connection()
            .execute(Statement::from_sql_and_values(
                manager.get_database_backend(),
                r#"ALTER TABLE chat_conversations
                   ADD COLUMN artifact_paths text[] NOT NULL DEFAULT '{}'::text[]"#,
                [],
            ))
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // ALTER TABLE chat_conversations DROP COLUMN artifact_paths
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("chat_conversations"))
                    .drop_column(Alias::new("artifact_paths"))
                    .to_owned(),
            )
            .await?;
        Ok(())
    }
}
```

> 备选：sea-orm-migration 的 `ColumnDef::array(ColumnType::Text)` 在 PG 后端生成 `text[]`，若 builder 能表达 `NOT NULL DEFAULT '{}'` 也可走 `alter_table` 路径（worker/job.rs 已有 `Statement::from_sql_and_values` 先例，两条路径任选其一，以实现阶段验证为准）。

### 2. 迁移注册（src/migration/mod.rs）

```rust
pub mod m20260816_000001_artifact_paths;
// Migrator::migrations() vec! 末尾追加：
Box::new(m20260816_000001_artifact_paths::Migration),
```

---

## 调用关系

```
m20260816_000001_artifact_paths::Migration
   └─→ chat_conversations.artifact_paths 列（up）/ 删列（down）
步骤 1（entity 字段 + feature）──→ 本步骤（列落地）──→ 步骤 3（checkpoint 事务内追加该列）
```

---

## 设计要点

1. **`text[]` 而非 JSONB / 新表**：ADR-028 决策 2 明确 `text[]`——列形态最简单、PG 原生数组可 `array_cat` 增量维护，无需新表（会话级产物索引只是一个路径清单，无独立查询维度）。`Vec<String>` 是 sea-orm 对 PG `text[]` 的标准映射（feature 已在步骤 1 开启）。

2. **默认值必须为空数组且 NOT NULL**：`DEFAULT '{}'::text[]` 保证：① 存量 conversation 行自动获得空数组（迁移无需回填脚本）；② checkpoint 追加逻辑（步骤 3）可安全 SELECT→合并，不出现 NULL 拼接异常。sea-orm-migration 的 `ColumnDef::array` + `default` 表达 PG 数组字面量可能受限，兜底方案：`manager.get_connection().execute(Statement::from_sql_and_values(db_backend, "ALTER TABLE chat_conversations ADD COLUMN artifact_paths text[] NOT NULL DEFAULT '{}'::text[]", []))`——两条路径任选其一，以实现阶段验证为准。

3. **本步骤收敛为纯迁移**：entity / DTO 字段与 sea-orm feature 已在步骤 1 与类型定义同步落地（`model_dto!` 逐字段映射 + feature 依赖三者须同一步骤才能编译）；步骤 2 只保证「DB 列存在」，运行时查询才不报缺列。实现阶段若步骤 1 与 2 连续提交，迁移执行顺序由 `Migrator::migrations` 保证。

4. **down 迁移对称**：删列回滚；生产环境 `down` 一般不用，但按项目迁移模板（参照 `m20260801_000002_add_user_email_phone` 增量 ALTER 模式）保持对称。
