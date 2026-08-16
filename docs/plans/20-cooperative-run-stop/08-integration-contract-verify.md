# 步骤 8：集成冒烟 + 契约同步 + 编译验证

> 文件：`src/test/integration/chat_stop_smoke.rs`（新增）、`src/test/integration/mod.rs`（登记）、`spec/agent-contract.md` / `spec/api-contract.md` / `spec/database-contract.md`（契约同步，经 /facai-contract）
> 依赖：步骤 1–7 全部

---

## 目标

端到端闭合验证停止链路（Redis 标志生命周期 / 端点三分支 / 入口即停收口），同步三份行为契约（agent / api / database），跑通编译 + 单测 + selfcheck 自检并提交。这是整个计划的验收步骤。

---

## 模块结构

```
src/test/integration/
├── mod.rs              ← 登记：pub mod chat_stop_smoke;
└── chat_stop_smoke.rs  ← 新增：真库冒烟（活体 PG + Redis，#[ignore]）
spec/
├── agent-contract.md   ← 契约同步（经 /facai-contract）
├── api-contract.md     ← 契约同步（经 /facai-contract）
└── database-contract.md ← 契约同步（经 /facai-contract）
```

---

## 核心定义（冒烟用例清单）

```rust
// src/test/integration/chat_stop_smoke.rs
//! 真库冒烟：协作式停止全链路（对齐 chat_sse_smoke 模式——活体 PG + Redis，#[ignore]）。
//! 运行：cargo test --lib -- integration::chat_stop_smoke --ignored --nocapture

// 标志生命周期：set → exists → consume（GETDEL 消费后不存在）→ TTL 语义由 Redis 兜底
#[test]
fn 取消标志_写读消费全生命周期() { ... }

// stop 端点三分支（经 handler 直调或路由层测试）：
#[test]
fn stop端点_存在未收口job写入标志() { ... }
//   插入 conversation + pending job → chat_stop → 断言 200 { status: "accepted" }
//   → 断言 Redis EXISTS agent:cancel:{id} == 1

#[test]
fn stop端点_waiting返回提示不写标志() { ... }
//   conversation.status = waiting → chat_stop → 200 { status: "waiting_hint" }
//   → 断言 Redis EXISTS == 0

#[test]
fn stop端点_已结束不写标志() { ... }
//   conversation.status = completed（无未收口 job）→ 200 { status: "noop" } → EXISTS == 0

#[test]
fn stop端点_归属校验同chat() { ... }
//   他用户 / 他租户 → 401 / 404（复用 /chat 断言模式）

// 入队清除 + 422 准入（决策 8/9）：
#[test]
fn chat入队_清除残留标志() { ... }
//   预置残留标志 → POST /chat（run）→ 断言入队后 Redis EXISTS == 0

#[test]
fn chat入队_未收口job拒绝422() { ... }
//   conversation + pending job → 再次 POST /chat → 断言 422（ApiError::Validation）

// 入口即停收口（worker 侧，扩展 worker_smoke 模式）：
#[test]
fn 入口即停_job完成且会话stopped() { ... }
//   预置标志 + pending job → worker claim 执行 → 断言：
//   job status == "completed"；conversation status == "stopped"；
//   Redis 通道收到 RUN_STARTED + RUN_FINISHED（stopReason == "stopped"），流闭合
//   **用户输入已随 stopped checkpoint 落盘**（消息表含本次输入 user 消息，无丢失——
//   步骤 5 设计要点 6：首轮即停时用户消息不能丢）

// chunk 级取消（如可注入短轮询间隔）：
#[test]
fn 运行中停止_下一安全点收口() { ... }
//   长推理 mock（或真实 LLM 慢流）+ 中途写入标志 → 断言最终收口 stopped
//   （依赖 watcher 轮询间隔；冒烟环境可用真实 Redis + 短轮询或等待轮询窗口）
```

---

## 契约同步（经 /facai-contract，改动点清单）

### spec/agent-contract.md

1. **§1 循环结果表**：新增一行 `| Stopped { partial } | /chat/stop 协作式停止（入口/轮头/chunk 安全点触发） | "stopped" |`；「loop MUST 永远以 Completed / Failed / Suspended / BudgetExhausted 之一收口」→ 加入 `Stopped`（共五种收口变体）。
2. **§1 最终状态落盘**：status 映射追加 `Stopped → "stopped"`；注明 Stopped 的收口 checkpoint 在安全点完成（run_core 跳过最终 checkpoint，对齐 Suspended）。
3. **新增「协作式停止」小节**（或并入 §1）：三级安全点（入口原子 DEL / 轮头令牌 / LLM chunk 令牌）；信号载体 `agent:cancel:{conversation_id}`（带 TTL，与状态机解耦）；收口 MUST：部分输出按消息格式落盘、**不产生空消息**、**不破坏 content 结构**（部分工具调用丢弃不落盘，防配对断裂）；终态事件 `RUN_FINISHED { outcome: Success, stopReason: "stopped" }`（outcome 枚举不变）。
4. **§6 流式事件映射**：`StreamEnd { stop_reason }` 行补注 `"stopped"` 取值（sink 翻译为 RUN_FINISHED + stopReason passthrough，机制已存在、仅取值新增）。

### spec/api-contract.md

1. **§智能体对话端点表**：新增 `| POST | /chat/stop | 需要 | application/json | 200 JSON {status, message} |`。
2. **POST /chat 流程**：状态校验补「存在未收口 job（pending/claimed）→ 422（决策 9，running 拦截之外的双提交闭合）」；写 job 前补「入队清除取消标志（DEL，决策 8）」；注明 POST /chat 现依赖 Redis 可用性（清除失败 → 500 可重试）。
3. **新增「/chat/stop 停止语义」段落**：三分支（accepted / waiting_hint / noop）与响应字段；幂等性；waiting 已知限制（两步语义：resume 决策取消挂起 → run 运行中再次 stop）；Redis 故障 → 500；归属校验同 /chat。

### spec/database-contract.md

1. **`chat_conversations.status` 值域表**：`stopped` 由「预留」转启用——追加 `| stopped | 协作式停止（ADR-025） | run 在安全点收口（checkpoint status="stopped"） |`；删除「stopped / error 为预留状态」中 stopped 的预留表述（error 仍预留）。
2. **agent_run_jobs**：无变更（停止不新增 job 状态；job 仍 completed/failed）。

### 无迁移变更

- 无新表 / 无新列 / 无新索引：`stopped` 是既有 String 列值域扩展，取消标志在 Redis——migration-contract 无需登记新迁移。

---

## 编译 / 自检 / 提交

```bash
# 1. 编译 + 单测
cargo build
cargo test --lib

# 2. 依赖红线自检（应无输出）
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/
grep -rn -E "use crate::shared::(config|schema|logger)::" src/shared/config/ src/shared/schema/ src/shared/logger/
grep -rn "use crate::shared::db" src/shared/models/
grep -rn "use crate::shared::models" src/shared/db/

# 3. 运行时写入口自检（应无输出）
grep -rn -E "\.save_msg\(|\.update_status\(|\.save_tool_execution\(" src/agent/loop_engine.rs

# 4. 全量自检（契约同步 + 编译 + 测试）
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast

# 5. 集成冒烟（需活体 PG + Redis；串行执行——并行会争抢共享 DB 全局池连接）
cargo test --lib -- integration::chat_stop_smoke --ignored --nocapture -- --test-threads=1

# 6. 提交（步骤间可分批提交；本步骤收口）
git add docs/plans/20-cooperative-run-stop/
git commit -m "docs(plan): 协作式停止 Run 实现计划（ADR-025）——Redis 标志+三级安全点+收口映射+准入扩展（决策 4/5/8/9）"
```

---

## 验收方式（整个计划跑通的定义）

1. `cargo build` + `cargo test --lib` 全绿（含步骤 7 新增用例：安全点收口 / 空消息 MUST / chunk 部分输出 / DTO）
2. selfcheck `--fast` 通过（依赖方向、写入口、契约同步无 WARN/ERROR；契约改动按上述清单落 spec/）
3. 集成冒烟通过：标志全生命周期、stop 三分支、入队清除 + 422、入口即停收口（job completed + conversation stopped + RUN_FINISHED stopReason="stopped"）
4. 手工验证路径（可选）：前端 POST /chat 后立刻 POST /chat/stop → SSE 收到 RUN_STARTED + RUN_FINISHED(stopReason=stopped) 并关闭；重复 stop 幂等 200；waiting 会话 stop 返回提示不写标志；已结束会话 stop 返回 noop

---

## 设计要点

1. **契约先行、代码后对**：契约改动清单在本计划即定稿（agent §1/新增小节、api 端点表与流程、database 值域表），编码阶段按 /facai-contract 方法论执行（冲突检查 + 验证闭环），避免实现完再补契约的漂移（facai-selfcheck 的契约同步检查会拦截未同步变更）。
2. **集成冒烟与单测的分工**：单测（步骤 7）验证确定性逻辑（令牌 → 收口）；冒烟验证外部依赖链路（Redis 标志 → watcher → 收口、端点 → 标志）。冒烟默认 `#[ignore]`（对齐 chat_sse_smoke / worker_smoke 既有约定），CI 不跑、本地验证跑。
3. **入口即停冒烟覆盖决策 5 核心论断**：pending job + 预置标志 → worker claim 后入口 GETDEL 命中 → job completed + conversation stopped——验证「pending/claimed 窗口 stop 立即生效、run 不会照常跑完」的正面后果，并断言 SSE 流以 RUN_FINISHED 正常闭合（无 idle 超时假错误）。
4. **无迁移是特性而非疏漏**：`stopped` 启用零 DB 改动（String 列无约束），取消标志在 Redis（有 TTL）——本计划不触碰 migration-contract 登记；若后续 status 列改枚举/约束，才需迁移（当前无此计划）。
5. **提交策略**：8 个步骤可分批提交（每步一个提交，对齐既有「docs(plan)」提交风格），步骤 8 收口时整体自检通过后合并；本计划文档（docs/plans/20-*）随步骤 8 一并提交（或步骤 1 起即提交计划文档——按流水线惯例：计划产出即提交）。
