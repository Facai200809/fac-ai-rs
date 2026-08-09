# 步骤 5：测试 + 行为契约更新

> 文件：`src/test/unit/worker_job.rs`、`src/test/integration/worker_smoke.rs`、`spec/`
> 依赖：[步骤 1-4](./README.md)

---

## 目标

为 worker 实现编写测试，并更新行为契约。

---

## 模块结构

```
src/test/
├── unit/
│   ├── mod.rs             ← 注册 worker_job 模块
│   └── worker_job.rs      ← resume payload 解析纯函数测试
└── integration/
    ├── mod.rs             ← 注册 worker_smoke 模块
    └── worker_smoke.rs    ← PG job claim/complete/fail 集成测试（#[ignore]）
```

---

## 核心定义

### 单元测试：worker_job.rs

```rust
//! Worker job 操作测试——resume payload 解析纯函数。

use crate::worker::job::parse_resume_payload;

#[test]
fn resume_payload_解析_resolved() {
    let payload = serde_json::json!([
        {"interruptId": "call_001", "status": "resolved", "payload": "用户回答"}
    ]);
    let decisions = parse_resume_payload(&payload).unwrap();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].tool_use_id, "call_001");
    assert_eq!(decisions[0].action, ResumeAction::Resume);
    // ... 验证 mode + value
}

#[test]
fn resume_payload_解析_cancelled() {
    // status = "cancelled" → ResumeAction::Cancel
    { ... }
}

#[test]
fn resume_payload_解析多条() {
    // 多个 ResumeEntry → 多个 ResumeDecision
    { ... }
}

#[test]
fn resume_payload_解析未知status默认resume() {
    // 未知 status → 默认 Resume（容错）
    { ... }
}

#[test]
fn resume_payload_空数组() {
    // 空数组 → 空 decisions
    { ... }
}

#[test]
fn resume_payload_解析非法json报错() {
    // 非法 JSON 结构 → Err
    { ... }
}
```

### 集成测试：worker_smoke.rs

```rust
//! Worker PG 队列集成测试（需 DB 连接，#[ignore] 默认跳过）。

#[tokio::test]
#[ignore]
async fn pg_job_claim_and_complete() {
    // 1. 插入 pending job
    // 2. claim_pending_job → Some(model)
    // 3. 再次 claim → None（已被 claim）
    // 4. complete_job → status = 'completed'
    { ... }
}

#[tokio::test]
#[ignore]
async fn pg_job_fail() {
    // 1. 插入 pending job
    // 2. claim → Some
    // 3. fail_job → status = 'failed', error_message 有值
    { ... }
}

#[tokio::test]
#[ignore]
async fn pg_stale_recovery() {
    // 1. 插入 claimed job（claimed_at = now - 3600s）
    // 2. reset_stale_state → job status = 'failed'
    { ... }
}
```

---

## 行为契约更新

### spec/api-contract.md（§5 补充 Worker 行为）

在 §5「智能体对话」中追加 Worker 消费侧行为描述：

```markdown
### Worker 消费行为

- Worker 进程（`mas worker`）轮询 `agent_run_jobs` 表，claim pending job 后执行。
- claim 使用 `FOR UPDATE SKIP LOCKED`，多 worker 实例安全。
- `job_type = "run"` → 调用 `AgentSession::chat(input_text)`。
- `job_type = "resume"` → 解析 `resume_payload`（AG-UI ResumeEntry）→ 调用 `AgentSession::resume(decisions)`。
- LoopEngine 通过 RedisStreamSink 自动发布 AG-UI 事件到 `agent:stream:{conversation_id}`。
- 完成后标记 job `completed`（含 Suspended）；失败标记 `failed` + error_message。
- 启动时自动重置 stale 状态：claimed job 超过 30 分钟标记 failed；running conversation 超过 30 分钟重置为 active。
```

### spec/database-contract.md（§2 补充 status 语义）

在 `agent_run_jobs` 表描述中补充 status 流转：

```markdown
- status 流转：pending → claimed（worker 领取）→ completed / failed
- stale 恢复：claimed 超过 30 分钟（worker 崩溃）→ failed
```

### spec/migration-contract.md

无新增迁移（agent_run_jobs 表已在 gateway 计划中创建）。

---

## 设计要点

1. **单元测试只覆盖纯函数**：`parse_resume_payload` 是纯函数（输入 JSON → 输出 Vec<ResumeDecision>），无需 DB / Redis。claim/complete/fail 涉及 DB，放集成测试。

2. **集成测试标记 #[ignore]**：参照现有 `checkpoint_smoke.rs` / `chat_sse_smoke.rs` 模式，集成测试需要活体 PG 连接，默认跳过。

3. **契约更新是描述性变更**（非确定性变更）：Worker 消费行为、status 流转、stale 恢复策略是新的行为描述，需语义判断后写入 spec。按 mas-contract 方法论，此变更来自 ADR-014（已 Accepted），直接更新。

4. **不新增 spec 文件**：Worker 行为自然归入 api-contract.md §5（/chat 端点章节的延伸）和 database-contract.md（表行为）。
