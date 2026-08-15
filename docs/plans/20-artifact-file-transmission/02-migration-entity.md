# 步骤 2：DB 迁移与实体（chat_conversations.artifact_paths text[]）

> 文件：`src/migration/m20260816_000001_artifact_paths.rs`、`src/migration/mod.rs`、`Cargo.toml`、`src/shared/models/chat.rs`（entity 字段）
> 依赖：[步骤 1](./01-shared-types.md)（DTO/entity 字段类型已定）

---

## 目标

为 `chat_conversations` 表新增 `artifact_paths text[]` 列（默认空数组），并让 sea-orm entity 以 `Vec<String>` 映射该列——会话级产物路径索引的落盘点（ADR-028 决策 2）。

---

## 模块结构

```
Cargo.toml                                    ← sea-orm 依赖新增 "postgres-array" feature
src/migration/
├── m20260816_000001_artifact_paths.rs        ← ALTER TABLE chat_conversations ADD COLUMN
└── mod.rs                                    ← Migrator::migrations 注册
src/shared/models/chat.rs                     ← conversation entity 增 artifact_paths: Vec<String>
```

---

## 核心定义

### 1. Cargo.toml（sea-orm feature 扩展）

```toml
sea-orm = { version = "2.0.0", features = [
    "sqlx-postgres",
    "runtime-tokio-rustls",
    "macros",
    "with-json",
    "postgres-array",   # 新增：启用 Vec<String> → text[] 映射（ADR-028 决策 2）
] }
```

### 2. 迁移（m20260816_000001_artifact_paths.rs）

```rust
/// 增量迁移：chat_conversations 新增 artifact_paths text[]（会话级产物路径索引，ADR-028）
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

### 3. Entity（src/shared/models/chat.rs）

```rust
pub mod conversation {
    entity_base_with_tenant!("chat_conversations", {
        user_id: i64,
        title: String,
        model: String,
        system_prompt: Option<String>,
        status: String,
        max_turns: i32,
        max_cost_usd: f64,
        total_turns: i32,
        total_cost_usd: f64,
        /// 会话级产物路径索引（text[]，默认空数组；write_file 成功追加，ADR-028 决策 2）
        artifact_paths: Vec<String>,
    });
    // Relation 不变
}
```

### 4. 迁移注册（src/migration/mod.rs）

```rust
pub mod m20260816_000001_artifact_paths;
// Migrator::migrations() vec! 末尾追加：
Box::new(m20260816_000001_artifact_paths::Migration),
```

---

## 调用关系

```
Cargo.toml postgres-array feature
   └─→ entity artifact_paths: Vec<String>  ← 列类型 text[] 映射
m20260816_000001_artifact_paths::Migration
   └─→ chat_conversations.artifact_paths 列（up）/ 删列（down）
步骤 3（checkpoint 事务内追加该列）← 依赖本步骤的列与 entity 就位
```

---

## 设计要点

1. **`text[]` 而非 JSONB / 新表**：ADR-028 决策 2 明确 `text[]`——列形态最简单、PG 原生数组可 `array_append` / `array_cat` 增量维护，无需新表（会话级产物索引只是一个路径清单，无独立查询维度）。`Vec<String>` 是 sea-orm 对 PG `text[]` 的标准映射。

2. **`postgres-array` feature 是必要新增**：sea-orm 2.0 默认不启用数组支持，entity 写 `Vec<String>` 需开 `postgres-array`（透传 sea-query/sqlx 的 array 类型注册）。该 feature 纯增量、不影响既有 JSONB 用法；`with-json` 保持不变。若 feature 与既有 sqlx 版本有冲突（Cargo.lock 重解析），以编译通过为准，feature 组合由实现阶段验证。

3. **默认值必须为空数组且 NOT NULL**：`DEFAULT '{}'::text[]` 保证：① 存量 conversation 行自动获得空数组（迁移无需回填脚本）；② checkpoint 追加逻辑（步骤 3）可安全 `array_cat`，不出现 NULL 拼接异常。sea-orm-migration 的 `ColumnDef::array` + `default` 表达 PG 数组字面量可能受限，兜底方案：`manager.get_connection().execute(Statement::from_sql_and_values(db_backend, "ALTER TABLE chat_conversations ADD COLUMN artifact_paths text[] NOT NULL DEFAULT '{}'::text[]", []))`——两条路径任选其一，以实现阶段验证为准。

4. **entity 字段与步骤 1 的 DTO 字段一一对应**：`Conversation DTO.artifact_paths: Vec<String>` ↔ entity `artifact_paths: Vec<String>` ↔ 列 `text[]`，`model_dto!` 宏逐字段映射要求三处类型一致；`Create` handler 用 `..Default::default()`，新建会话自动得空数组，零 handler 改动。

5. **down 迁移对称**：删列回滚；生产环境 `down` 一般不用，但按项目迁移模板（参照 `m20260801_000002_add_user_email_phone` 增量 ALTER 模式）保持对称。
