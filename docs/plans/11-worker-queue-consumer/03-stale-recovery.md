# 步骤 3：Stale Run 恢复

> 文件：`src/worker/job.rs`（追加函数）
> 依赖：[步骤 2](./02-job-ops.md)（job.rs 已创建）

---

## 目标

Worker 启动时自动重置上次崩溃遗留的 stale 状态：conversation 卡在 `running`、job 卡在 `claimed`。

---

## 核心定义

```rust
/// stale 判定阈值（秒）——超过此时长的 running/claimed 视为僵尸
const STALE_THRESHOLD_SECS: i64 = 1800; // 30 分钟

/// 启动时重置 stale 状态
///
/// 做两件事：
/// 1. 将 status='claimed' 且 claimed_at < (now - 1800s) 的 job 标记为 failed
/// 2. 将 status='running' 且 updated_at < (now - 1800s) 的 conversation 重置为 'active'
///
/// 返回重置的记录数（日志用）。
pub async fn reset_stale_state(db: &DatabaseConnection) -> anyhow::Result<(usize, usize)> {
    // stale_jobs: UPDATE agent_run_jobs SET status = 'failed',
    //   error_message = 'worker 重启自动恢复'
    //   WHERE status = 'claimed' AND claimed_at < $cutoff
    { ... }

    // stale_convs: UPDATE chat_conversations SET status = 'active'
    //   WHERE status = 'running' AND updated_at < $cutoff
    { ... }

    Ok((stale_jobs_count, stale_convs_count))
}
```

---

## 调用关系

```
worker::run() 启动序列
    │
    ├── reset_stale_state(db) → (jobs_reset, convs_reset)
    │       └→ info! 日志："重置 {jobs_reset} 个 stale job, {convs_reset} 个 stale conversation"
    │
    ├── 主循环开始
    └── ...
```

---

## 设计要点

1. **为什么要重置 conversation 而不只重置 job**：gateway 校验 `conversation.status == "running"` 来拒绝并发 run。如果 worker 崩溃后 conversation 卡在 running，该会话将永久不可用——用户无法发新消息。

2. **为什么用 30 分钟阈值**：agent run 可能持续数分钟（多轮 LLM + 工具执行）。30 分钟覆盖绝大多数正常场景。阈值过短会误杀正在运行的 job；过长则 stale 恢复不及时。后续可提为配置项。

3. **为什么 conversation 重置为 'active' 而非 'failed'**：
   - `active` 表示会话可用，用户可立即重试——体验最好。
   - 关联的 job 已标记为 `failed`，失败原因可追溯。
   - `failed` 会阻止用户看到正确状态（gateway 只拦 `running`，其他状态都放行，但前端可能对 `failed` 有特殊处理）。

4. **多 worker 安全**：如果有多个 worker 实例同时启动，stale 恢复的 UPDATE 是幂等的——重置已重置的记录只是覆盖相同值。30 分钟阈值确保不会误杀其他 worker 正在处理的 job（它们 claimed_at 是最近的）。

5. **只重置 deleted_at IS NULL 的记录**：软删除的 job/conversation 不参与恢复。
