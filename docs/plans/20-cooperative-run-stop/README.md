# 计划 20：协作式停止 Run（ADR-025 /chat/stop）

> **决策依据**：[ADR-025](../../../decisions/025-cooperative-run-stop.md)（协作式停止 Run）
> **联动决策**：[ADR-026](../../../decisions/026-chat-send-subscribe-split.md)（发送/订阅拆分——pending 窗口动因，接口形态不属本计划）、[ADR-012](../../../decisions/012-ag-ui-protocol-compliance.md)（AG-UI 零私有扩展）

**目标**：为用户提供确定性、幂等的停止能力——`POST /chat/stop` 写入 Redis 取消标志 `agent:cancel:{conversation_id}`（带 TTL），run 在三级安全点（入口原子 DEL / 轮头 / LLM chunk）协作式收口：部分内容按消息格式落盘 → `status = "stopped"`（启用 DB 既有预留值）→ `RUN_FINISHED { outcome: Success, stopReason: "stopped" }` → job `completed`。同时闭合双提交窗口：`POST /chat` 入队清除取消标志（决策 8）+ 未收口 job 拦截 422（决策 9）。

验证命令：`cargo build` + `cargo test --lib`（新增/更新单测全绿）+ `bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast`；集成冒烟：`cargo test --lib -- integration::chat_stop_smoke --ignored --nocapture -- --test-threads=1`（需活体 PG + Redis；串行执行——并行跑会争抢共享的 10 连接 DB 全局池导致连接超时）。

---

## 架构总览

```
src/
├── shared/
│   ├── redis/
│   │   └── cancel.rs                 ← 新增：取消标志 Redis 原语（key/set/clear/consume/exists + TTL）
│   └── schema/
│       └── chat.rs                   ← 扩展：ChatStopInput / ChatStopResponse DTO
├── gateway/
│   ├── mod.rs                        ← 扩展：AppState 增 redis_pool（取消标志操作入口）
│   ├── router.rs                     ← 扩展：/chat/stop 路由 + OpenAPI 存根
│   └── handler/business/chat.rs      ← 扩展：has_unclosed_job 判定 + chat_run 入队清除/422 + chat_stop handler
├── agent/
│   ├── cancel.rs                     ← 新增：RunCancel 协调器（进程内令牌 + Redis 观察 watcher + 入口消费/收口删除）
│   ├── loop_engine.rs                ← 扩展：LoopOutcome::Stopped + 三级安全点 + 收口映射 + 终态事件
│   ├── provider/trait.rs             ← 扩展：LlmProvider::chat_stream_cancellable（默认退化为 chat_stream）
│   ├── provider/core.rs              ← 扩展：GenaiProvider chunk 级取消检查 + 部分输出组装
│   ├── mod.rs                        ← 扩展：print_outcome 补 Stopped 分支（CLI 穷尽 match，编译必须）
│   └── repl.rs                       ← 扩展：AgentSession::new_persistent 装配 RunCancel；chat/resume 挂 watcher
├── worker/
│   └── mod.rs                        ← 扩展：handle_outcome 增加 Stopped 分支
├── cli/
│   └── repl.rs                       ← 扩展：handle_outcome 补 Stopped 分支（REPL 穷尽 match，编译必须）
└── test/
    ├── unit/
    │   ├── cancel.rs                 ← 新增：RunCancel 令牌语义 / watcher 生命周期
    │   ├── loop_engine.rs            ← 扩展：Stopped 收口路径单测
    │   ├── provider.rs               ← 扩展：chunk 级取消部分输出组装
    │   └── chat_handler.rs           ← 扩展：ChatStop DTO / 判定辅助（纯逻辑部分）
    └── integration/
        └── chat_stop_smoke.rs        ← 新增：真 Redis+PG 冒烟（标志生命周期 / stop 语义 / 入口即停）
```

**未涉及**（显式排除）：
- ADR-026 的接口形态（POST /chat 改纯触发 + GET /chat/stream）——独立计划；本计划在**现行 POST /chat（SSE 响应）**上叠加入队清除与 422 拦截，接口形态不改变，ADR-026 落地后停止逻辑零改动
- ADR-027（finish 物化）——独立计划，已由 [计划 19](../19-finish-summary-materialization/README.md) 覆盖
- 无新表 / 无新迁移（`stopped` 是既有 String 列的既有预留值；取消标志在 Redis 不在 DB）
- 无新 AG-UI wire 事件类型（复用 `StreamEnd` → `RUN_FINISHED` + passthrough `stopReason`，对齐 ADR-012）
- 无 `cancelling` 中间状态、SSE 断连不联动停止、事件回放（ADR-018 另行决策）、job 作用域标志（决策 8 已放弃）

---

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 1 | [01-shared-cancel-primitives.md](./01-shared-cancel-primitives.md) | `shared/redis/cancel.rs` 取消标志原语（key 构造 / SET+TTL / DEL / GETDEL 消费 / EXISTS）+ `ChatStopInput/Response` DTO | 无 |
| 2 | [02-gateway-chat-admission.md](./02-gateway-chat-admission.md) | AppState 增 `redis_pool`；`has_unclosed_job` 判定；`chat_run` 入队清除（决策 8）+ 未收口 job 拦截 422（决策 9） | 1 |
| 3 | [03-gateway-chat-stop-endpoint.md](./03-gateway-chat-stop-endpoint.md) | `POST /chat/stop` handler（幂等三分支：写标志 / waiting 提示 / 已结束 no-op）+ 路由 + OpenAPI | 1, 2 |
| 4 | [04-agent-run-cancel.md](./04-agent-run-cancel.md) | `agent/cancel.rs` `RunCancel`：进程内令牌 + Redis 观察 watcher + 入口消费 / 收口删除 | 1 |
| 5 | [05-loop-engine-stop.md](./05-loop-engine-stop.md) | `LoopOutcome::Stopped` + 三级安全点（入口 / 轮头 / 推理后）+ 收口映射与终态事件 + `AgentSession` watcher 接线 + worker `handle_outcome` | 4 |
| 6 | [06-provider-chunk-cancel.md](./06-provider-chunk-cancel.md) | `LlmProvider::chat_stream_cancellable` 扩展 + GenaiProvider 流式循环 chunk 级检查 + 部分输出组装（空消息 / 配对完整性 MUST） | 4, 5 |
| 7 | [07-unit-tests.md](./07-unit-tests.md) | 单元测试：RunCancel 令牌 / LoopEngine 安全点与收口 / provider chunk 部分输出 / gateway 纯逻辑 | 2, 3, 5, 6 |
| 8 | [08-integration-contract-verify.md](./08-integration-contract-verify.md) | 集成冒烟 + spec 契约同步（agent / api / database 三处）+ 编译 / 自检 / 提交 | 全部 |

---

## 依赖关系图

```
步骤 1（shared 原语 + DTO）
   ├─→ 步骤 2（gateway /chat 扩展：pool + 判定 + 入队清除 + 422）─→ 步骤 3（/chat/stop 端点）
   │
   └─→ 步骤 4（RunCancel 协调器）─→ 步骤 5（LoopEngine 安全点/收口 + trait 扩展）
                                         │
                                         └─→ 步骤 6（GenaiProvider chunk 级实现）
                                              （4→5→6 为 agent 主线，核心汇聚点在步骤 5）

   ║ 并行分支：步骤 2/3（gateway 线）与步骤 4/5/6（agent 线）无交叉依赖，可并行开发 ║

   步骤 7（单元测试）──依赖── 2, 3, 5, 6
   步骤 8（集成 + 契约 + 验证）──依赖── 全部
```

- 步骤 1 是一切基础（Redis 原语 + DTO），先落地
- 步骤 2→3 串行（同改 gateway chat handler）；步骤 4→5→6 串行（同改 agent 运行时）
- 步骤 7、8 收尾（测试与契约分别对应 agent/gateway 产物）

---

## 复用决策记录（复用优先决策树执行结果）

> 设计每个新类型前已全局搜索 `src/`，结论：**无跨层重复建设、无 shared 现有实现不满足需求的情况，无需用户决策**。

| 新设计 | 决策树结论 | 说明 |
|--------|-----------|------|
| Redis 取消标志操作 | 新建（无相近实现） | `shared/redis/` 仅有 publisher（PUBLISH）/ connector（池），无 KV 原语；新建 `cancel.rs`，复用 `connector::create_pool` 全局池与 publisher 的 5s 超时模式 |
| `RunCancel` 令牌+watcher | 新建（无相近实现） | agent 层无任何取消机制（`mcp_assembled: AtomicBool` 仅幂等标记，非取消）；新建 `agent/cancel.rs` |
| `LoopOutcome::Stopped` | 扩展现有枚举 | 在 `loop_engine.rs` 既有枚举上加变体，不建平行类型（教训：master loop 消息类型双实现） |
| 停止终态事件 | 复用现有 | `StreamEnd { stop_reason: "stopped" }` → `RUN_FINISHED { outcome: Success, stopReason: "stopped" }`——复用 `AguiEvent::RunFinished.stop_reason` passthrough 扩展字段，零新 wire 类型（ADR-012） |
| conversation `stopped` | 启用 DB 预留值 | `chat_conversations.status` 与 `schema::chat::ConversationStatus::Stopped` 均已预留，零迁移 |
| `has_unclosed_job` 判定 | 新建（gateway 层） | 复用 `run_job` entity + sea-orm 既有查询模式；查询逻辑在 gateway handler（gateway → shared 合法方向），不放进 `shared/db`（其不得依赖 models，ARCHITECTURE §3.2.4） |
| 部分工具调用丢弃 | 决策 8 弃 job 作用域标志同源 | 不落盘部分 tool_use（防 tool_use/tool_result 配对断裂，对齐 compactor 废弃窗口裁剪的教训） |

---

## 约定

- **依赖方向**：`agent/gateway/worker → shared`（`use crate::` 只往下走）；`agent → shared::redis` 合法（RedisStreamSink 已有先例）；`gateway` 不得引用 `worker`/`agent` 业务代码
- **import 风格**：跨模块绝对路径 `use crate::shared::redis::cancel;`，禁止 `super::super::` 相对跳跃
- **模块登记**：新增 `shared/redis/cancel.rs` / `agent/cancel.rs` 必须在对应 `mod.rs` 登记 `pub mod cancel;`；新增测试文件在 `src/test/unit|integration/mod.rs` 登记
- **命名**：类型 PascalCase、函数 snake_case、常量 UPPER_SNAKE_CASE（如 `CANCEL_TTL_SECS` / `CANCEL_POLL_INTERVAL`）；Redis key 用既有前缀风格 `agent:cancel:{conversation_id}`
- **注释语言**：中文；公开函数必须有 `///` 文档注释；模块级 `//!` 描述职责
- **错误处理**：`anyhow::Result`；gateway handler 用 `Result<_, ApiError>`；Redis 操作失败不 panic（入口消费失败 fail-open，见步骤 4/5 设计要点）
- **日志**：`tracing` 宏；不打印 Redis 连接串明文
- **写入口唯一（红线）**：停止收口仍走 `checkpoint()` 唯一写入口（`persist_step`），不在循环体散落 `save_msg` / `update_status` 直调
- **AG-UI 合规（红线）**：不新增事件 type；`RUN_FINISHED.outcome` 只用官方枚举（Success），停止表达走 `stopReason: "stopped"` passthrough 扩展字段
- **伪代码**：本计划所有代码块为 Rust 语法伪代码（含类型/trait/签名），函数体用 `{ ... }` 占位，编码阶段按此实现

## 已知限制（ADR-025 负面后果，本计划如实保留）

- 工具执行期不可中断（最长 `tool_timeout_secs`），取消在下一安全点生效
- `waiting` 会话 stop 仅返回提示（两步语义：resume 决策取消挂起 → run 运行中再次 stop）
- chunk 级中断的部分输出不计成本（无 usage 捕获，`cost_usd = 0`）
- Redis 故障时 stop 返回 5xx 可重试；run 不受影响继续（入口消费失败 fail-open）
- 无 `cancelling` 中间状态；停止过程 conversation 仍显示 `running` 直到收口
