# 计划 11：Worker 队列消费实现

> 依据 ADR-014（Gateway Chat 异步调度架构），实现 Worker 侧的 PG 队列消费。

---

## 目标

Worker 进程轮询 `agent_run_jobs` 表，claim pending job → 复用 `AgentSession` 执行 LoopEngine → 标记 job 完成/失败。配套实现 stale run 恢复与优雅退出。

验证命令：`mas worker`（启动后用 `curl -X POST /chat` 触发 job，观察 worker 日志消费）。

---

## 架构总览

```
Gateway (POST /chat)                     Worker (mas worker)
     │                                        │
     │ 写入 agent_run_jobs (pending)           │ 轮询 pending job
     │ 返回 SSE 流 (订阅 redis)                │
     │                                   ┌────┴────┐
     │                              claim (FOR UPDATE SKIP LOCKED)
     │                                   │        │
     │                              spawn task (Semaphore 限并发)
     │                                   │        │
     │                              AgentSession::new_persistent
     │                              + chat() / resume()
     │                                   │        │
     │                              LoopEngine → RedisStreamSink
     │                                   │        │
     │  ◄──── AG-UI 事件 (redis pub/sub) ─┘        │
     │                                              │
     │                              update job → completed / failed
     └──────────────────────────────────────────────┘
```

### 文件结构

```
src/worker/
├── mod.rs           ← 主入口 run() + 主循环 + Semaphore 并发 + 优雅退出
└── job.rs           ← PG 队列操作（claim/complete/fail）+ resume payload 解析

src/shared/config/
└── loader.rs        ← WorkerConfig 增加 poll_interval 字段

src/shared/config/
├── config.toml      ← 同步 poll-interval
└── config.example.toml ← 同步 poll-interval

src/test/
├── unit/worker_job.rs       ← resume payload 解析纯函数测试
└── integration/worker_smoke.rs ← PG job claim/complete 集成测试（#[ignore]）
```

---

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|----------|------|
| 1 | [01-config-extension.md](./01-config-extension.md) | WorkerConfig 增加 `poll_interval` 字段 + 三处同步 | 无 |
| 2 | [02-job-ops.md](./02-job-ops.md) | PG 队列 claim/complete/fail + ResumeEntry→ResumeDecision 解析 | 步骤 1 |
| 3 | [03-stale-recovery.md](./03-stale-recovery.md) | 启动时自动重置 stale running conversations + orphan claimed jobs | 步骤 2 |
| 4 | [04-worker-loop.md](./04-worker-loop.md) | 主循环 + Semaphore 并发 + SIGINT 优雅退出 + CLI 入口对接 | 步骤 2, 3 |
| 5 | [05-tests-and-contracts.md](./05-tests-and-contracts.md) | 单元测试 + 集成测试 + 行为契约更新 | 步骤 1-4 |

---

## 依赖关系图

```
┌────────────┐
│ 步骤 1     │ Config 扩展
│ (config)   │
└─────┬──────┘
      │
      ▼
┌────────────┐
│ 步骤 2     │ Job Ops (claim/complete/fail + resume payload)
│ (job.rs)   │
└──┬──────┬──┘
   │      │
   ▼      ▼
┌──────┐ ┌──────────┐
│步骤 3│ │ 步骤 4   │
│stale │ │ worker   │ ←── 依赖 2+3
│recov │ │ loop     │
└──────┘ └────┬─────┘
              │
              ▼
         ┌────────────┐
         │ 步骤 5     │ Tests + Contracts
         └────────────┘
```

步骤 2 → 3 可串行；步骤 4 依赖 2+3；步骤 5 在最后。

---

## 设计约定

### 复用决策

| 需求 | 复用方案 | 理由 |
|------|----------|------|
| Agent 运行时装配 | `AgentSession::new_persistent` + `chat()` / `resume()` | agent/repl.rs 已封装全套（provider/registry/hooks/session/sink/engine），doc comment 明确「供 CLI REPL 与未来 gateway/worker 场景调用」 |
| AG-UI DTO | `ResumeEntry` / `ResumeDecision` | 已在 shared/schema/agui.rs 和 agent/mod.rs 定义 |
| PG 队列表 | `run_job` Entity | 已在 shared/models/agent.rs 定义 |
| Redis 事件 | `RedisStreamSink`（AgentSession 内部） | LoopEngine 自动发布 AG-UI 事件，worker 无需额外处理 |

### 用户确认的决策

| 决策 | 选择 | 来源 |
|------|------|------|
| Stale run 恢复 | 启动时自动重置 stale running conversations | 用户 AskUserQuestion |
| 优雅退出 | 支持——SIGINT 停止轮询，等待 in-flight job | 用户 AskUserQuestion |

### 依赖方向

```
worker → shared (config / db / models / schema)
worker → agent (AgentSession 公共 API)
```

符合 coding-rule.md §1 白名单 `worker → shared, agent(仅接口)`。
注意：ARCHITECTURE.md §3.1 当前仅列 `worker → shared`，需在实现时同步更新为 `worker → shared, agent(仅接口)`。

### 命名与风格

- 绝对路径 import：`use crate::shared::...` / `use crate::agent::repl::AgentSession`
- 中文注释：`///` 公开函数 + `//!` 模块说明
- 错误传播用 `?`，日志用 `tracing` 宏

---

## 已知限制

1. **DB 连接池**：`connector::connect` 使用全局单例池缓存（按 URL），所有 `AgentSession` 实例共享同一个池。max_concurrency=100 时 100 个 task 竞争同一个池的 max_connections（config 默认 10），高并发时连接可能排队（acquire_timeout 10s 快速失败）。
2. **`mas serve` 命令**：当前 `serve()` 中 `gateway::run(cfg)?` 阻塞导致 `worker::run(cfg)?` 不执行（cli/mod.rs:82）。本计划不修复——用 `mas gateway` + `mas worker` 分别启动。
3. **Stale 阈值**：硬编码 30 分钟（1800s），后续可提为配置。
