# 步骤 3：MemoryInjector——冷/温记忆加载与格式化

> 文件：`src/agent/context/memory_injector.rs`（新）
> 依赖：无

---

## 目标

从 `mem_cold` / `mem_warm` 二表加载当前用户的持久记忆，过滤过期、截断条数、格式化为 prompt 段落，供 ContextBuilder 拼接。

---

## 模块结构

```
src/agent/context/
├── mod.rs               ← +pub mod memory_injector;
└── memory_injector.rs   ← MemoryInjector + load_cold + load_warm + inject
```

---

## 核心定义

### 3.1 MemoryInjector

```rust
// src/agent/context/memory_injector.rs

use sea_orm::DatabaseConnection;
use crate::shared::models::memory::{cold, warm};
use crate::shared::schema::memory::MemoryRecord;
use crate::shared::db::reader;

/// 记忆注入器——从冷/温表加载记忆并格式化为 system_prompt 片段
pub struct MemoryInjector {
    /// 数据库连接
    db: DatabaseConnection,
    /// 温记忆最大注入条数，默认 10
    max_warm_records: usize,
}

impl MemoryInjector {
    pub fn new(db: DatabaseConnection, max_warm_records: usize) -> Self {
        Self { db, max_warm_records }
    }

    /// 加载冷记忆
    ///
    /// - `entity_id` + `entity_type` 匹配
    /// - 按 confidence 降序
    /// - 无数量限制（冷记忆通常数量少）
    pub async fn load_cold(
        &self,
        tenant_id: i64,
        entity_id: i64,
        entity_type: &str,
    ) -> anyhow::Result<Vec<MemoryRecord>> {
        // cold::Entity::find()
        //   .filter(cold::Column::TenantId.eq(tenant_id))
        //   .filter(cold::Column::EntityId.eq(entity_id))
        //   .filter(cold::Column::EntityType.eq(entity_type))
        //   .filter(cold::Column::DeletedAt.is_null())
        //   .order_by_desc(cold::Column::Confidence)
        //   .all(&self.db)
        //   .await
        //   .map(|models| models.into_iter().map(MemoryRecord::from).collect())
        ...
    }

    /// 加载温记忆
    ///
    /// - `entity_id` + `entity_type` 匹配
    /// - 过滤 `expires_at` 已过期的（`expires_at > now_millis()`）
    /// - 按 `created_at` 降序，取前 `max_warm_records` 条
    pub async fn load_warm(
        &self,
        tenant_id: i64,
        entity_id: i64,
        entity_type: &str,
    ) -> anyhow::Result<Vec<MemoryRecord>> {
        // warm::Entity::find()
        //   .filter(warm::Column::TenantId.eq(tenant_id))
        //   .filter(warm::Column::EntityId.eq(entity_id))
        //   .filter(warm::Column::EntityType.eq(entity_type))
        //   .filter(warm::Column::DeletedAt.is_null())
        //   // expires_at: None（永不过期）或 > now
        //   .filter(
        //     warm::Column::ExpiresAt
        //       .is_null()
        //       .or(warm::Column::ExpiresAt.gt(base::now_millis()))
        //   )
        //   .order_by_desc(warm::Column::CreatedAt)
        //   .limit(self.max_warm_records as u64)
        //   .all(&self.db)
        //   .await
        //   .map(|models| models.into_iter().map(MemoryRecord::from).collect())
        ...
    }

    /// 一步加载全部并格式化为 prompt 段落
    ///
    /// 返回 `None` 表示无记忆（空注入，ContextBuilder 不拼接对应段落）。
    pub async fn inject(
        &self,
        tenant_id: i64,
        user_id: i64,
    ) -> anyhow::Result<MemoryInjection> {
        // let cold = self.load_cold(tenant_id, user_id, "user").await?;
        // let warm = self.load_warm(tenant_id, user_id, "user").await?;
        // MemoryInjection {
        //     cold_section: _format_cold_section(&cold),
        //     warm_section: _format_warm_section(&warm),
        // }
        ...
    }
}

/// 格式化后的记忆注入结果
pub struct MemoryInjection {
    /// 冷记忆段落（None = 无冷记忆）
    pub cold_section: Option<String>,
    /// 温记忆段落（None = 无温记忆）
    pub warm_section: Option<String>,
}
```

### 3.2 格式化函数（private）

```rust
/// 格式化冷记忆为 "## 长期记忆（用户画像）" 段落
fn _format_cold_section(records: &[MemoryRecord]) -> Option<String> {
    // 无记录 → None
    // 有记录 → "## 长期记忆（用户画像）\n\n- {key}: {value}\n..."
    ...
}

/// 格式化温记忆为 "## 近期记忆" 段落
fn _format_warm_section(records: &[MemoryRecord]) -> Option<String> {
    // 同冷记忆，标题不同
    ...
}
```

---

## 调用关系

```
LoopEngine.run_inner()
│
├─ MemoryInjector::new(db, max_warm_records)
│
├─ loop 前:
│     injector.inject(tenant_id, user_id)
│       ├─ load_cold → Vec<MemoryRecord>
│       ├─ load_warm → Vec<MemoryRecord> (截断到 max_warm_records)
│       ├─ _format_cold_section → Option<String>
│       ├─ _format_warm_section → Option<String>
│       └─ → MemoryInjection { cold_section, warm_section }
│
└─ context_builder.build(..., cold_section, warm_section, ...)
```

---

## 设计要点

1. **直接使用 sea-orm Entity API 而非 `db::reader` 泛型**：`db::reader` 的泛型方法（`one`/`all`/`list`）适用于简单 CRUD，记忆查询涉及多条件过滤（实体 + 租户 + 软删除 + 过期时间 + 排序 + limit），明显超出泛型上限。直接用 Entity Finder API 是合理的——它仍然是 sea-orm 的标准用法，只是跳过了 project 的薄封装层。

2. **温记忆过期判断**：`expires_at` 为 `None` 表示永不过期（对应 `memory_write` 工具写入 `mem_warm` 时 `expires_at=None` 的情况）；有值且 > `base::now_millis()` 表示在有效期内。

3. **冷记忆不截断数量**：设计决策——冷记忆是长期用户画像，通常条数很少（< 20），截断反而丢失信息。如果未来冷记忆膨胀，可加 `max_cold_records` 配置。当前简单处理。

4. **纯内存模式降级**：当 `ConversationContext` 为 `None`（纯内存模式）时，MemoryInjector 不构造。LoopEngine 直接在 `ContextBuilder::build` 中传 `None` 给冷/温段落。计划在步骤 5 处理。
