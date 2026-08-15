# 步骤 1：共享层取消标志原语与停止 DTO

> 文件：`src/shared/redis/cancel.rs`（新增）、`src/shared/redis/mod.rs`（登记）、`src/shared/schema/chat.rs`（扩展）
> 依赖：无（一切步骤的基础）

---

## 目标

在共享层落地 ADR-025 决策 1 的信号载体：Redis key `agent:cancel:{conversation_id}` 的完整操作原语（写入带 TTL / 清除 / 原子消费 / 存在性探测），以及 `/chat/stop` 的请求/响应 DTO。本步骤不包含任何调用方逻辑。

---

## 模块结构

```
src/shared/
├── redis/
│   ├── mod.rs        ← 登记：pub mod cancel;
│   ├── connector.rs  ← 复用（全局池，零改动）
│   ├── publisher.rs  ← 复用（5s 超时包装模式参考，零改动）
│   └── cancel.rs     ← 新增：取消标志原语
└── schema/
    ├── mod.rs        ← 登记（chat 已登记）
    └── chat.rs       ← 扩展：ChatStopInput / ChatStopResponse（API 请求/响应 DTO 段）
```

---

## 核心定义

```rust
// src/shared/redis/cancel.rs
//! Redis 取消标志原语——ADR-025 协作式停止的信号载体。
//!
//! key 规则：`agent:cancel:{conversation_id}`（与 stream channel `agent:stream:{id}` 前缀风格一致）。
//! 生命周期：Gateway POST /chat 入队清除 → POST /chat/stop 写入 → run 入口原子 DEL 消费
//!          → 每轮循环头检查（经 agent 层令牌，见步骤 4）→ run 收口删除（卫生性清理）。
//! 与 conversation.status 状态机完全解耦：checkpoint 不触碰该 key（ADR-025 决策 1）。

use deadpool_redis::Pool;

/// 取消标志 TTL 秒数（卫生性兜底，防 worker 崩溃悬挂；对齐 worker 的 STALE_THRESHOLD_SECS = 1800）
pub const CANCEL_TTL_SECS: u64 = 1800;

/// 构造取消标志 key：`agent:cancel:{conversation_id}`
pub fn cancel_key(conversation_id: i64) -> String { ... }

/// 写入取消标志：SET key "1" EX {CANCEL_TTL_SECS}
///
/// 幂等：重复写入覆盖同值；TTL 每次写入刷新（stop 重试延长兜底窗口）。
/// 失败语义：返回 Err → 调用方（/chat/stop）映射 5xx（ADR-025 负面后果：Redis 故障时停止信号不可达）。
pub async fn set_cancel_flag(pool: &Pool, conversation_id: i64) -> anyhow::Result<()> { ... }

/// 清除取消标志：DEL key（入队清除决策 8 / 收口删除卫生性清理）
///
/// 幂等：key 不存在时 DEL 成功（返回 0），不报错。
pub async fn clear_cancel_flag(pool: &Pool, conversation_id: i64) -> anyhow::Result<()> { ... }

/// 原子消费取消标志：GETDEL key（判定 + 清除合一，Redis 6.2+ 原子命令）
///
/// - 命中（key 存在）→ 删除并返回 true（run 入口即停，决策 5）
/// - 未命中 → 返回 false（正常执行）
/// - 失败语义：Redis 不可达 → 返回 Err；调用方（run 入口）按「无标志」fail-open（ADR-025：Redis 故障时 run 不受影响继续）
pub async fn consume_cancel_flag(pool: &Pool, conversation_id: i64) -> anyhow::Result<bool> { ... }

/// 探测取消标志是否存在：EXISTS key（不消费）
///
/// 供 agent 层 watcher 轮询（步骤 4）：探测命中后置位进程内令牌。
/// 探测不删除 key——真正的消费/删除归入口 GETDEL / 收口 DEL。
pub async fn cancel_flag_exists(pool: &Pool, conversation_id: i64) -> anyhow::Result<bool> { ... }
```

```rust
// src/shared/schema/chat.rs（追加到「API 请求 / 响应 DTO」段）
//! /chat/stop 请求体——threadId 复用 /chat 的雪花 ID 字符串形态（ADR-015）

/// 停止 run 请求（POST /chat/stop）
#[derive(Debug, Deserialize, ToSchema)]
pub struct ChatStopInput {
    /// 会话线程 ID（= conversation_id 十进制字符串）
    pub thread_id: String,
}

/// 停止 run 响应（幂等：无论何种分支均 200）
#[derive(Debug, Serialize, ToSchema)]
pub struct ChatStopResponse {
    /// 停止受理语义：accepted（已写入取消标志）/ waiting_hint（挂起提示走 resume）/ noop（无运行中 run）
    pub status: String,
    /// 明确提示文案（前端可直接展示）
    pub message: String,
}
```

---

## 调用关系

```
POST /chat/stop ──set_cancel_flag──► shared::redis::cancel（SET key EX TTL）
POST /chat 入队 ──clear_cancel_flag─► shared::redis::cancel（DEL，决策 8）
run 入口（agent）─consume_cancel_flag► shared::redis::cancel（GETDEL，决策 5）
watcher（agent）──cancel_flag_exists► shared::redis::cancel（EXISTS）
run 收口（agent）─clear_cancel_flag─► shared::redis::cancel（DEL，卫生性）
```

全部 Redis 命令经 `deadpool_redis` 池连接（复用 `connector::create_pool` 全局缓存），命令执行包 5s 超时（复用 `publisher::publish` 的 timeout 包装模式）。

---

## 设计要点

1. **原子消费用 GETDEL 而非 EXISTS+DEL 两步**：决策 5 要求「判定 + 清除合一」——两步操作在并发 stop 写入下可能消费到「判定后、删除前」新写入的标志（语义漂移）；GETDEL 是 Redis 6.2+ 单命令原子，判定与删除不可分割。`redis` crate 1.4.1 经 `redis::cmd("GETDEL")` 原生命令即可（与现有 `cmd("PUBLISH")` 用法一致，无需新依赖）。
2. **TTL 定为常量 1800s 而非配置项**：TTL 纯属卫生性兜底（决策 8 之后降级为「防 key 无限堆积」），对齐 `worker/job.rs` 的 `STALE_THRESHOLD_SECS = 1800` 既有风格；不引入配置字段（避免 config.example.toml / loader / validate 三处同步的噪音，coding-rule §6）。如需运营可调，后续再升配置。
3. **EXISTS 与 GETDEL 职责分离**：watcher 只探测（不删除），入口才消费（删除）——保证「入口 DEL 消费的必为本次入队之后写入的合法停止标志」论断（决策 5）不被 watcher 破坏；key 的删除权只属于入口 GETDEL 与收口/入队 DEL，单一写删语义。
4. **失败语义分层（对齐 ADR-025 负面后果）**：`set_cancel_flag` 失败 → 调用方报 5xx（用户可重试）；`consume_cancel_flag` 失败 → 调用方 fail-open（run 继续）；`clear_cancel_flag` / `cancel_flag_exists` 失败 → 仅 warn 日志（卫生性动作不阻断）。分层依据：写入是用户意图表达（失败必须告知），消费是运行路径（失败不得误杀），清理是 best-effort。
5. **DTO 放 `shared/schema/chat.rs` 而非 `agui.rs`**：`agui.rs` 是 AG-UI wire 契约（RunAgentInput 等），`chat.rs` 已含平台 API 请求/响应 DTO 段（CreateConversationRequest 等）；`/chat/stop` 是平台管理端点而非 AG-UI 协议端点，归 chat.rs 与 `ConversationStatus` 同源。`thread_id` 用 String 而非 i64——对齐 ADR-015（雪花 ID 字符串序列化）与 `/chat` 的 `threadId` 形态，前端无需类型转换。
6. **复用优先**：`shared/redis/` 现有 `publisher.rs`（PUBLISH 原语 + 5s 超时）与 `connector.rs`（全局池缓存）——本模块只新增 KV 原语，命令超时包装直接复用 publisher 的 timeout 模式，不重复实现池管理。
