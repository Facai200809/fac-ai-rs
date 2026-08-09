# 步骤 2：PG 队列操作 + Resume Payload 解析

> 文件：`src/worker/job.rs`
> 依赖：[步骤 1](./01-config-extension.md)（WorkerConfig 已就绪）

---

## 目标

实现 Worker 消费 PG 队列的核心操作：原子 claim、完成标记、失败标记，以及 ResumeEntry → ResumeDecision 的纯函数转换。

---

## 模块结构

```
src/worker/
├── mod.rs   ← pub mod job; 声明
└── job.rs   ← 本步骤全部实现
```

---

## 核心定义

### PG 队列操作

```rust
//! Worker PG 队列操作——claim / complete / fail + resume payload 解析。

use sea_orm::DatabaseConnection;
use sea_orm::entity::prelude::*;

use crate::shared::models::agent::run_job;

/// 原子 claim 一条 pending job（FOR UPDATE SKIP LOCKED）
///
/// 多 worker 实例安全：SKIP LOCKED 跳过已被其他 worker 锁定的行。
/// claim 成功后 status → 'claimed'，claimed_at → now_millis。
pub async fn claim_pending_job(db: &DatabaseConnection) -> anyhow::Result<Option<run_job::Model>> {
    // SQL 语义：
    //   UPDATE agent_run_jobs
    //   SET status = 'claimed', claimed_at = $now
    //   WHERE id = (
    //     SELECT id FROM agent_run_jobs
    //     WHERE status = 'pending' AND deleted_at IS NULL
    //     ORDER BY created_at ASC
    //     LIMIT 1 FOR UPDATE SKIP LOCKED
    //   )
    //   RETURNING *
    { ... }
}

/// 标记 job 完成
pub async fn complete_job(db: &DatabaseConnection, job_id: i64) -> anyhow::Result<()> {
    // UPDATE agent_run_jobs SET status = 'completed', completed_at = $now
    // WHERE id = $job_id
    { ... }
}

/// 标记 job 失败
pub async fn fail_job(
    db: &DatabaseConnection,
    job_id: i64,
    error_message: &str,
) -> anyhow::Result<()> {
    // UPDATE agent_run_jobs SET status = 'failed', error_message = $msg
    // WHERE id = $job_id
    { ... }
}
```

### Resume Payload 解析（纯函数）

```rust
use crate::agent::{ResumeAction, ResumeDecision, ResumeMode};
use crate::shared::schema::agui::ResumeEntry;

/// 将 AG-UI ResumeEntry 列表转换为 agent ResumeDecision 列表
///
/// 映射规则：
/// - interrupt_id → tool_use_id
/// - status == "resolved" → ResumeAction::Resume
/// - status == "cancelled" → ResumeAction::Cancel
/// - 其他 status → 默认 Resume（容错）
/// - mode 固定 UseResult（用户决策注入工具结果）
/// - payload → value（原样传递）
pub fn parse_resume_payload(payload: &serde_json::Value) -> anyhow::Result<Vec<ResumeDecision>> {
    { ... }
}

/// ResumeEntry → ResumeDecision 单条转换（内部辅助）
fn map_resume_entry(entry: &ResumeEntry) -> ResumeDecision {
    { ... }
}
```

---

## 调用关系

```
worker 主循环 (步骤 4)
    │
    ├── claim_pending_job(db) ──→ Option<run_job::Model>
    │                                    │
    │                    ┌───────────────┤
    │                    ▼               ▼
    │             job_type == "run"  job_type == "resume"
    │                    │               │
    │             AgentSession::     parse_resume_payload()
    │             chat(input)        → AgentSession::resume()
    │                    │               │
    │                    └───────┬───────┘
    │                            ▼
    │                       LoopOutcome
    │                            │
    ├── complete_job(db, id) ← Completed / BudgetExhausted / Suspended
    └── fail_job(db, id, msg) ← Failed / Err
```

---

## 设计要点

1. **FOR UPDATE SKIP LOCKED 是 PG 队列的标准模式**：多 worker 实例并发 claim 互不冲突。`SKIP LOCKED` 跳过已被锁定的行，避免阻塞等待。sea-orm 原生不支持此语法，需用 `raw_query` 或 `Statement::from_sql_and_values`。

2. **claim 使用 UPDATE ... RETURNING 而非 SELECT + UPDATE 两步**：单条 SQL 原子完成 claim，消除 SELECT→UPDATE 间隙的竞态。

3. **complete/fail 是幂等的**：只按 job_id 更新，不检查 status。即使重复调用也只是覆盖相同值。

4. **parse_resume_payload 是纯函数**：可独立单元测试。接受 `serde_json::Value`（从 DB JSONB 读出），反序列化为 `Vec<ResumeEntry>` 再映射为 `Vec<ResumeDecision>`。

5. **map_resume_entry 的 mode 固定 UseResult**：AG-UI 的 ResumeEntry 不含 mode 字段（协议只有 status + payload）。UseResult 是最自然的语义——用户决策直接作为工具结果注入。Replay 模式（原参数重跑工具）在 HITL 场景罕见，如需可通过 forwardedProps 扩展。
