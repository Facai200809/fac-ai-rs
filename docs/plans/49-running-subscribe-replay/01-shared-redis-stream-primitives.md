# 步骤 1：shared/redis 新增 turn_stream Stream 原语

> 文件：`src/shared/redis/turn_stream.rs`（+ 登记 `src/shared/redis/mod.rs`）
> 依赖：无（仅 `shared/config`，与 publisher 同级叶子）

---

## 目标

为"统一 Redis Stream 两用"提供最小 Stream 原语：key 命名约定、XADD 写入、XRANGE 补发读取、XREAD 阻塞实时、删除、存在性、run_meta 键读写与 TTL 兜底。延续 `publisher.rs` 的连接获取 + 5s 超时模板，**不新增模块**、复用 `shared/redis` 已连接口。

---

## 模块结构

```
src/shared/redis/
├── mod.rs          ← 登记 pub mod turn_stream;
└── turn_stream.rs  ← 本步骤主体
```

---

## 核心定义

```rust
//! 统一的 Redis Stream 单 turn 事件流原语（ADR-049）。

use deadpool_redis::Pool;

/// 事件流 key 前缀（沿用既有 pub/sub channel 命名，turn 级存在性）
const STREAM_PREFIX: &str = "agent:stream:";
/// run 元数据 key 前缀（run 级，跨 turn 保持）
const RUN_META_PREFIX: &str = "agent:runmeta:";

/// 构造单 turn 事件流的 stream key：`agent:stream:{conversation_id}`
pub fn turn_stream_key(conversation_id: i64) -> String { ... }

/// 构造 run 元数据 key：`agent:runmeta:{conversation_id}`
pub fn run_meta_key(conversation_id: i64) -> String { ... }

/// run 元数据（agent 写 / gateway 读以构造 RUN_STARTED）
#[derive(Serialize, Deserialize)]
pub struct RunMeta {
    /// 当前 run 的 runId（AG-UI 首条 RUN_STARTED 携带，与实时一致）
    pub run_id: String,
}

/// XADD 一条事件：以 auto ID 追加到 turn stream，返回 entry ID
pub async fn xadd(pool: &Pool, conversation_id: i64, event_json: &str)
    -> anyhow::Result<Option<String>> { ... }

/// XRANGE 自流起点读到当前（补发用），返回 (entry_id, event_json) 列表
pub async fn xrange_all(pool: &Pool, conversation_id: i64)
    -> anyhow::Result<Vec<(String, String)>> { ... }

/// XREAD 阻塞：自 from_id 之后读新条目（实时用，独立/广播语义），
/// 无新数据时阻塞 block_ms；返回 (entry_id, event_json, stream_deleted)，
/// stream_deleted 表示 key 已/正消失（供调用方重置游标）。
pub async fn xread_block(pool: &Pool, conversation_id: i64, from_id: &str, block_ms: u64)
    -> anyhow::Result<Option<(String, String, bool)>> { ... }

/// DEL 删除 turn stream（turn end 落库后 / 会话停止）
pub async fn del(pool: &Pool, conversation_id: i64) -> anyhow::Result<()> { ... }

/// 判定 turn stream 是否存在（未落盘区间暗号）
pub async fn exists(pool: &Pool, conversation_id: i64) -> anyhow::Result<bool> { ... }

/// 写 run_meta + 设 TTL
pub async fn set_run_meta(pool: &Pool, conversation_id: i64, meta: &RunMeta)
    -> anyhow::Result<()> { ... }

/// 读 run_meta（gateway 构造 RUN_STARTED 取 runId）
pub async fn get_run_meta(pool: &Pool, conversation_id: i64) -> anyhow::Result<Option<RunMeta>> { ... }

/// 删 run_meta（RunFinished / 会话停止）
pub async fn del_run_meta(pool: &Pool, conversation_id: i64) -> anyhow::Result<()> { ... }

/// 给 turn stream 加短 TTL 兜底（防异常未删，如 10 分钟），XADD 时附带
async fn apply_ttl(pool: &Pool, key: &str, ttl_secs: u64) -> anyhow::Result<()> { ... }

/// 兜底 TTL 时长
const TURN_STREAM_TTL_SECS: u64 = 600;
```

**Stream entry 编码**：`XADD key * event <json>`——单一 `event` field，value 为 AG-UI 事件 JSON 字符串（与现 pub/sub 载荷同构）。

---

## 调用关系

```
agent (stream_sink) ─► xadd ▸ turn_stream(XADD)
loop_engine         ─► del  ▸ turn_stream(DEL)
gateway (sse.rs)    ─► exists / xrange_all ▸ 补发
                    ─► xread_block       ▸ 实时
                    ─► get_run_meta      ▸ RUN_STARTED 取 runId
```

---

## 设计要点

1. **为什么沿用 `agent:stream:{id}` 作 stream key**：与既有 channel 命名一致，改造成本最低；turn 级存在性即"未落盘区间"暗号——存在→补发，不存在→不补。run_meta 单独用 `agent:runmeta:{id}`（run 级，跨 turn 保持，与 stream 的 turn 级生命周期解耦）。
2. **为什么 `xread_block` 返回 stream_deleted**：turn end 删流会重建同一 key，XREAD 游标可能失效；需让调用方感知"key 消失"以重置游标，避免永久漏事件或死等。
3. **TTL 兜底**：XADD 后用 `EXPIRE` 附 10 分钟；`del`/`del_run_meta` 是主动清理，TTL 覆盖异常未删路径，防单 turn stream 无限增长。
4. **复用而非自造**：沿用 `publisher.rs` 的 `pool.get()` + `tokio::time::timeout(5s)` 模板；不重新引入 redis 连接管理。
5. **依赖方向**：本模块仅 `use crate::shared::config`（若需读配置）与 `deadpool_redis`，不触应用层，符合叶子约束。