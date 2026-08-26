# 步骤 4：数据库迁移（建两表 + model 列改型）

> 文件：`src/migration/m20260826_000001_llm_resources.rs`（新）+ `src/migration/mod.rs`
> 依赖：[步骤 3](./03-entities-data-layer.md)（Entity/DTO 已定义，列结构定稿）

---

## 目标

落地数据库变更：新建 `llm_providers` / `llm_models` 两表；将 `agent_defs.model`、`chat_conversations.model` 从字符串列改为 `model_id`（bigint 雪花）。表结构与步骤 3 的 Entity 严格对齐。

---

## 核心定义（sea-orm-migration 伪代码）

```rust
/// m20260826_000001_llm_resources
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, m: &SchemaManager) -> Result<(), DbErr> {
        // 1. 建 llm_providers 表
        m.create_table(Table::create()
            .table(llm_providers)
            .col(Column::define(BigInteger, "id").primary_key())
            .col(Column::define(BigInteger, "tenant_id"))
            .col(Column::define(BigInteger, "created_at"))
            .col(Column::define(BigInteger, "updated_at"))
            .col(Column::define(BigInteger, "deleted_at").nullable())
            .col(Column::define(String, "name"))
            .col(Column::define(String, "base_url"))
            .col(Column::define(String, "provider"))
            .col(Column::define(String, "api_key_ciphertext"))
            .to_owned()).await?;

        // 2. 建 llm_models 表（provider_id 外键 → llm_providers.id）
        m.create_table(Table::create()
            .table(llm_models)
            .col(... /* 同 Base + tenant_id */)
            .col(Column::define(String, "model_name"))
            .col(Column::define(BigInteger, "provider_id"))
            .col(Column::define(Boolean, "is_default"))
            .foreign_key(ForeignKey::create().from<llm_models>(provider_id).to<llm_providers>(id))
            .to_owned()).await?;

        // 3. model → model_id 列改型（依赖外部既有删除表别名，见设计要点 2）
        //    agent_defs.model:    string → bigint
        //    chat_conversations.model: string → bigint
        ...
    }
    async fn down(&self, m: &SchemaManager) -> Result<(), DbErr> { /* 反向 */ }
}
```

---

## 调用关系

```
cli migrate → migration/m20260826_000001_llm_resources.rs → PG(两新表 + 列改型)
                                            ▲ 步骤 3 Entity 列定义是权威
```

---

## 设计要点

1. **列结构以步骤 3 Entity 为权威**：`id/tenant_id/created_at/updated_at/deleted_at` 五列 Base 固定；`api_key_ciphertext` 用 `text`（base64 密文）而非 `bytea`，便于查询与调试排障但不含明文。
2. **列改型是破坏性变更，存量数据处理已定案**：`agent_defs.model` / `chat_conversations.model` 现为字符串，改 bigint 后存量行无法按字符串映射到现有 llm_models（新表初始为空）。**用户已确认「存量可重建，直接丢弃」**：列改型直接落地，旧字符串 model 值丢弃（置 0/NULL），不回填映射——新增模型的默认兜底由后续 `is_default` 机制与超管配置建立。
3. **外键 `llm_models.provider_id → llm_providers.id`**：保证模型不悬挂于不存在的提供方；超管删除 provider 时须先处理其模型（步骤 7 handler 负责顺序）。
4. **`is_default` 用 Boolean + 软删**：默认锁唯一由步骤 7 的 set-default 事务保证（先全 false 再单条 true），DB 层不加 partial unique 约束（避免复杂索引），唯一性语义由应用层事务承载。
5. **迁移登记**：新迁移须在 `src/migration/mod.rs` 追加，并同步 `spec/migration-contract.md`（facai-selfcheck 自动修补）。

**验收**：`cli migrate` 成功；`\d llm_providers`/`\d llm_models` 字段符合 Entity；`agent_defs.model`、`chat_conversations.model` 变为 bigint；`down` 可回滚。