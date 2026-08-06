# 步骤 4：store 记忆查询下沉 + Session 孤儿方法清理

> 文件：`src/agent/store.rs`（改）、`src/agent/session.rs`（改）、`src/test/unit/session.rs`（改）
> 依赖：无

---

## 目标

1. 在 `store.rs`（`ConversationContext`）新增 `load_memories`：冷/温记忆查询下沉 store
   （ADR-002 决策 1 的"查询复用 store 层"落地）
2. 清理 Session 孤儿方法（ADR-002 决策 3 的"加载链路唯一化"落地）：
   - 删除 `load_from_db`（已被 `run()` 的 `load_checkpoint` 取代，零调用）
   - 删除 `enforce_window`（窗口裁剪逻辑已迁移为 `context::builder::trim_to_window`，步骤 2）
   - 删除 `set_system_prompt`（system prompt 组装已由 ContextBuilder 在推理请求视图完成）
   - **保留** `last_user_message`（ContextBuilder 任务锚点数据源，步骤 2 调用）

---

## 模块结构

```
src/agent/store.rs                ← [改] +MemoryBundle +ConversationContext::load_memories
src/agent/session.rs              ← [改] -load_from_db -enforce_window -set_system_prompt（保留 last_user_message）
src/test/unit/session.rs          ← [改] 删对应测试，enforce_window 测试迁移到 context.rs
src/test/unit/context.rs          ← [新] trim_to_window 测试（步骤 2 已建，此处补充迁移用例）
```

---

## 核心定义

### 4.1 store 记忆查询（store.rs）

```rust
// src/agent/store.rs

use crate::shared::models::memory::{cold, warm};
use crate::shared::schema::memory::MemoryRecord;

/// 冷/温记忆查询结果（MemoryInjector 只消费此结构做格式化）
#[derive(Debug, Clone, Default)]
pub struct MemoryBundle {
    /// 冷记忆（按 confidence 降序，无数量限制）
    pub cold: Vec<MemoryRecord>,
    /// 温记忆（按 created_at 降序，已过滤过期，未截断条数）
    pub warm: Vec<MemoryRecord>,
}

impl ConversationContext {
    /// 加载冷/温记忆（查询下沉 store——agent 层唯一持久化通道）
    ///
    /// - 冷记忆：`tenant_id + entity_id + entity_type` 匹配，`deleted_at IS NULL`，
    ///   按 confidence 降序，无数量限制（冷记忆通常条数少）
    /// - 温记忆：同上匹配 + `expires_at IS NULL OR expires_at > now_millis()`，
    ///   按 created_at 降序，不在此截断条数（条数策略由 MemoryInjector 决定）
    pub async fn load_memories(
        &self,
        entity_id: i64,
        entity_type: &str,
    ) -> anyhow::Result<MemoryBundle> {
        // let cold_rows = cold::Entity::find()
        //     .filter(cold::Column::TenantId.eq(self.tenant_id))
        //     .filter(cold::Column::EntityId.eq(entity_id))
        //     .filter(cold::Column::EntityType.eq(entity_type))
        //     .filter(cold::Column::DeletedAt.is_null())
        //     .order_by_desc(cold::Column::Confidence)
        //     .all(&self.db)
        //     .await?;
        // let warm_rows = warm::Entity::find()
        //     .filter(warm::Column::TenantId.eq(self.tenant_id))
        //     .filter(warm::Column::EntityId.eq(entity_id))
        //     .filter(warm::Column::EntityType.eq(entity_type))
        //     .filter(warm::Column::DeletedAt.is_null())
        //     .filter(
        //         warm::Column::ExpiresAt.is_null()
        //             .or(warm::Column::ExpiresAt.gt(base::now_millis())),
        //     )
        //     .order_by_desc(warm::Column::CreatedAt)
        //     .all(&self.db)
        //     .await?;
        // Ok(MemoryBundle {
        //     cold: cold_rows.into_iter().map(MemoryRecord::from).collect(),
        //     warm: warm_rows.into_iter().map(MemoryRecord::from).collect(),
        // })
        ...
    }
}
```

> `MemoryRecord::from(Model)` 已存在（`schema/memory.rs` 提供 cold / warm / hot 三套 From 实现），直接复用。

### 4.2 Session 孤儿方法清理（session.rs）

```rust
// src/agent/session.rs —— 删除以下方法（含模块 doc 注释中"上下文管理"相关表述同步收敛）：

// ✂️ 删除：pub async fn load_from_db(...)          —— 加载链路统一走 store::load_checkpoint
// ✂️ 删除：pub fn enforce_window(&mut self, ...)    —— 逻辑迁移至 context::builder::trim_to_window
// ✂️ 删除：pub fn set_system_prompt(&mut self, ...) —— 组装由 ContextBuilder 在请求视图完成

// ✅ 保留：pub fn last_user_message(&self) -> &str  —— ContextBuilder 任务锚点数据源
// ✅ 保留：pub fn restore_from_snapshot(&mut self, ...) —— run() 恢复执行现场（plan 04 既有）

// ⚠️ 同步更新 store.rs 中引用 load_from_db 的注释（L333 / L482），改为引用 load_recent_messages
```

### 4.3 测试迁移（test/unit/session.rs）

| 原测试 | 处理 |
|:---|:---|
| `set_system_prompt首条为system时原地替换` | **删除**（方法废弃；行为由 ContextBuilder::apply 测试覆盖） |
| `set_system_prompt首条非system时插入新system` | **删除**（同上） |
| `enforce_window历史为空时不变` 及同类窗口测试 | **迁移**到 `context.rs` 的 `trim_to_window` 用例（语义等价：保留 system + 最近 N turn；None 消息保留） |
| `last_user_message*` 系列 | **保留**（方法保留） |
| `load_from_db` 相关 | 无既有测试，直接删除方法 |

---

## 调用关系

```
LoopEngine.run_inner()（步骤 6）
│
├─ store.load_memories(session.user_id, "user")     ← 本步骤：查询下沉 store
│     └─ → MemoryBundle { cold, warm }
│
├─ memory_injector.format(&bundle.cold, &bundle.warm)   ← 步骤 1：纯格式化
│
└─ context_builder.apply(&session, &mut req, &injection) ← 步骤 2：组装 + 窗口裁剪
```

会话/消息加载链路（唯一化后）：

```
run() → store.load_checkpoint(max_context_window)
         └─ load_recent_messages(db, conv_id, max_window_turns)   ← 两阶段 distinct-turn 查询
session.restore_from_snapshot(restore)                             ← 恢复 Budget/状态/历史窗口
```

---

## 设计要点

1. **`load_memories` 不截断 warm 条数**：查询只负责"取全部符合条件的记录"，
   条数策略（`max_warm_records`）是展示层关注点，留在 MemoryInjector（步骤 1 设计要点 2）；
   若未来数据量膨胀再下沉 SQL LIMIT，接口不变。

2. **为何查询下沉 store 而非 MemoryInjector 自持 DB**（ADR-002 决策 1）：store 是
   agent 层唯一持久化通道（含读），自持 DB 会在 context 组件中开第二道持久化入口，
   破坏依赖内聚。代价是 store 增加一个读方法，换来"所有持久化行为可审计"的一致性。

3. **`load_from_db` 删除的连带影响**：`store.rs` 两处注释（L333、L482）以
   `Session::load_from_db` 为参照说明行为，需同步改为引用 `load_recent_messages`，
   避免文档引用已删除符号。

4. **`last_user_message` 为何保留**：任务锚点需要"最近一条 user 消息"，ContextBuilder
   在 BeforeInference 相位需要它；该方法是纯内存查询，不属于加载链路，保留在 Session
   （Session 仍是运行时状态容器，只是不再承担"加载"与"裁剪"职责）。

5. **删除前检查**：`grep -rn "load_from_db\|enforce_window\|set_system_prompt" src/` 应只剩
   session.rs 定义处与 store.rs 注释处；`last_user_message` 在 session.rs 定义 +
   builder.rs 调用（步骤 2 后）。

---

## 测试（`src/test/unit/context.rs` / `session.rs`）

- 迁移后 `trim_to_window` 覆盖原 `enforce_window` 全部语义（含 system 保留、None 保留）
- `load_memories` 属 DB 集成行为，归口 `src/test/integration/`（若有 DB 测试环境）或
  由 e2e 覆盖；纯单元层不 mock DB（与既有 `agent_store` 测试风格一致，只测纯函数）
