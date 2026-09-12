//! 统一的 Redis Stream 单 turn 事件流原语。
//!
//! ADR-049：将实时事件通道由 pub/sub（即发即弃）升级为**统一的 Redis Stream**，
//! 使"订阅时补发未落盘单 turn 事件"成为可能。本模块提供最小 Stream 原语：
//! - key 命名（turn stream 沿用 `agent:stream:{conversation_id}`，存在性即"未落盘区间"暗号）
//! - [`xadd`]：事件追加（XADD）
//! - [`xrange_all`]：自流起点读到当前（补发用）
//! - [`xread`]：自游标后读新条目（实时用，**非阻塞** XREAD + 调用方间隔轮询；独立 XREAD、广播语义）
//! - [`end_cursor`]：读取当前流末端 entry id，作订阅起始游标钉点
//! - [`del`] / [`exists`]：turn 生命周期清理与暗号判定
//! - [`RunMeta`] + [`set_run_meta`] / [`get_run_meta`] / [`del_run_meta`]：当前 run 元数据（仅 runId）
//! - TTL 兜底：XADD / set_run_meta 附带短过期，防异常未删导致事件流无限增长
//!
//! 设计约束：
//! - 复用 [`publisher::stream_channel`] 作 turn stream key，不新造前缀；
//! - 沿用 `publisher` 的连接获取 + 5s 超时模板，命令超时可控；
//! - 事件载荷为 AG-UI 事件 JSON 字符串（单一 `event` field），与旧 pub/sub 载荷同构。
//!
//! 为何实时用**非阻塞** XREAD，不用 XREAD BLOCK（重要）：
//! redis-rs async 走 multiplexed connection，对阻塞命令有两处致命坑——
//! 1) 自带默认 `response_timeout=500ms`：空闲流上服务端要真阻塞满 block_ms 才回 nil，
//!    超过 500ms 会被客户端提前掐断，抛 `timed out`（曾见 BLOCK=1000ms 时空闲 SSE 每轮告警）；
//! 2) BLOCK 属"阻塞命令"，可能毒化该连接——复用池中被后续命令命中即 broken pipe，
//!    长期运行会积累。
//! 非阻塞 XREAD 秒回、不占连接、与客户端读超时无关，是最稳的实时轮询原语。

use deadpool_redis::Pool;

use crate::shared::redis::publisher::stream_channel;

/// turn 事件流的兜底 TTL（秒）：异常未删时由 Redis 自动回收
const TURN_STREAM_TTL_SECS: u64 = 600;
/// turn 收尾的主动置短过期秒数（ADR-051）：turn 落库后置此 TTL 让流自然过期，
/// 给 gateway XREAD 留出读走 turn 末尾收尾事件的窗口，替代「立即 DEL」
pub const TURN_TTL_EXPIRE_SECS: u64 = 60;
/// 单条 redis 命令超时（远程慢 / 闪断时等待上限）
const CMD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// run 元数据 key 前缀（run 级，跨 turn 保持）
const RUN_META_PREFIX: &str = "agent:runmeta:";

/// redis stream entry 的事件载荷 field 名（XADD 的 field-value pair 的 field）
const EVENT_FIELD: &str = "event";

/// 当前 run 的元数据（agent 写 / gateway 读以构造 RUN_STARTED）
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RunMeta {
    /// 当前 run 的 runId（AG-UI 首条 RUN_STARTED 携带，与实时一致）
    pub run_id: String,
}

/// 构造单 turn 事件流的 stream key：`agent:stream:{conversation_id}`
///
/// 与既有 pub/sub channel 命名一致（复用 [`stream_channel`]），改造成本最低。
/// key 的存在性即"是否有未落盘单 turn 事件可补发"的暗号。
pub fn turn_stream_key(conversation_id: i64) -> String {
    stream_channel(conversation_id)
}

/// 构造 run 元数据 key：`agent:runmeta:{conversation_id}`
pub fn run_meta_key(conversation_id: i64) -> String {
    format!("{RUN_META_PREFIX}{conversation_id}")
}

/// 以超时上限执行一次 redis 命令
async fn with_timeout<T, F>(f: F) -> anyhow::Result<T>
where
    F: futures::future::Future<Output = anyhow::Result<T>>,
{
    tokio::time::timeout(CMD_TIMEOUT, f)
        .await
        .map_err(|_| anyhow::anyhow!("Redis 命令超时（{CMD_TIMEOUT:?}）"))
        .and_then(|r| r)
}

/// XADD 追加一条事件到 turn stream，返回 entry ID
///
/// 事件以单一 `event` field 存入（值为 AG-UI 事件 JSON）。
/// 同时附短 TTL 兜底：异常未删时由 Redis 自动回收，防事件流无限增长。
pub async fn xadd(pool: &Pool, conversation_id: i64, event_json: &str) -> anyhow::Result<()> {
    with_timeout(async {
        let key = turn_stream_key(conversation_id);
        let mut conn = pool.get().await?;
        redis::cmd("XADD")
            .arg(&key)
            .arg("*")
            .arg(EVENT_FIELD)
            .arg(event_json)
            .query_async::<String>(&mut conn)
            .await?;
        // TTL 兜底（幂等，重复 EXPIRE 无副作用）
        let _ = redis::cmd("EXPIRE")
            .arg(&key)
            .arg(TURN_STREAM_TTL_SECS)
            .query_async::<i64>(&mut conn)
            .await;
        Ok::<_, anyhow::Error>(())
    })
    .await
}

/// 从补发/游标读取视角抽象的单条事件
#[derive(Clone, Debug)]
pub struct StreamEntry {
    /// stream entry ID（单调递增，天然 cursor）
    pub id: String,
    /// AG-UI 事件 JSON
    pub event_json: String,
}

/// 解析 XRANGE / XREAD 返回的 field-value 列表，取 `event` field 载荷
fn extract_event(fields: Vec<(String, String)>) -> String {
    fields
        .into_iter()
        .find(|(k, _)| k == EVENT_FIELD)
        .map(|(_, v)| v)
        .unwrap_or_default()
}

/// 解析 **XREAD** 回复（每条流：`[stream, [[id, [field, value, ...]], ...]]`）为扁平 entry 列表
///
/// - XREAD 回复带一个额外的**流名层**：`Vec<(stream, Vec<(id, Vec<(field, value)>)>)>`
///   （可同时读多条流）。此处丢弃流名，压平为 `Vec<StreamEntry>`。
/// - 与 XRANGE 结构不同，不能混用（见 [`parse_xrange_entries`]）。
fn parse_xread_entries(
    reply: Vec<(String, Vec<(String, Vec<(String, String)>)>)>,
) -> Vec<StreamEntry> {
    reply
        .into_iter()
        .flat_map(|(_, id_entries)| {
            id_entries
                .into_iter()
                .map(|(id, fields)| StreamEntry {
                    id,
                    event_json: extract_event(fields),
                })
        })
        .collect()
}

/// 解析 **XRANGE** 回复（单流：`[[id, [field, value, ...]], ...]`）为扁平 entry 列表
///
/// XRANGE 是**单流**命令，回复**不带流名层**：`Vec<(id, Vec<(field, value)>)>`
/// ——这是与 XREAD 回复的关键差异（曾因误用 XREAD 类型导致字段值被解析为嵌套数组而报错）。
fn parse_xrange_entries(reply: Vec<(String, Vec<(String, String)>)>) -> Vec<StreamEntry> {
    reply
        .into_iter()
        .map(|(id, fields)| StreamEntry {
            id,
            event_json: extract_event(fields),
        })
        .collect()
}

/// XRANGE 自流起点读到当前（订阅补发用）
///
/// 返回当前 turn event stream 的**全部**事件；key 不存在时返回空列表。
pub async fn xrange_all(pool: &Pool, conversation_id: i64) -> anyhow::Result<Vec<StreamEntry>> {
    with_timeout(async {
        let key = turn_stream_key(conversation_id);
        let mut conn = pool.get().await?;
        let reply = redis::cmd("XRANGE")
            .arg(&key)
            .arg("-")
            .arg("+")
            .query_async::<Vec<(String, Vec<(String, String)>)>>(&mut conn)
            .await?;
        Ok::<_, anyhow::Error>(parse_xrange_entries(reply))
    })
    .await
}

/// 非阻塞 XREAD：自 `from_id` 之后读不超过 `count` 条新条目（实时轮询用）
///
/// - 返回后立即结束、不占连接。调用方以固定间隔轮询实现实时（见 [`turn_stream_key`] 模块注释：
///   不用 BLOCK 是规避 redis-rs 对阻塞命令的 `response_timeout` 掐断与连接毒化两坑）。
/// - 无新条目 / 流不存在 → 立即返回空 Vec。
/// - `from_id` 语义：XREAD 返回 **严格大于** `from_id` 的条目。续读用上一批末条 id
///   （不重不漏）；订阅起始用 [`end_cursor`] 钉点（或空流时 `"0"`）。
pub async fn xread(
    pool: &Pool,
    conversation_id: i64,
    from_id: &str,
    count: usize,
) -> anyhow::Result<Vec<StreamEntry>> {
    with_timeout(async {
        let key = turn_stream_key(conversation_id);
        let mut conn = pool.get().await?;
        let reply = redis::cmd("XREAD")
            .arg("COUNT")
            .arg(count)
            .arg("STREAMS")
            .arg(&key)
            .arg(from_id)
            .query_async::<Vec<(String, Vec<(String, Vec<(String, String)>)>)>>(&mut conn)
            .await?;
        Ok::<_, anyhow::Error>(parse_xread_entries(reply))
    })
    .await
}

/// 读取当前流末端的 entry id（订阅起始游标钉点）
///
/// 流不存在 / 为空 → 返回 `"0"`：`XREAD from "0"` 读不到任何旧条目，且新条目 id 恒大于 `"0"`，
/// 以此为基天然只取订阅之后写入的增量，不会重放旧流。
pub async fn end_cursor(pool: &Pool, conversation_id: i64) -> anyhow::Result<String> {
    with_timeout(async {
        let key = turn_stream_key(conversation_id);
        let mut conn = pool.get().await?;
        // XREVRANGE key + - COUNT 1 → 最高一条 entry 的 id；无 entry 返回空
        let reply = redis::cmd("XREVRANGE")
            .arg(&key)
            .arg("+")
            .arg("-")
            .arg("COUNT")
            .arg(1)
            .query_async::<Vec<(String, Vec<(String, String)>)>>(&mut conn)
            .await?;
        Ok::<_, anyhow::Error>(
            reply
                .into_iter()
                .next()
                .map(|(id, _)| id)
                .unwrap_or_else(|| "0".into()),
        )
    })
    .await
}

/// DEL 删除 turn stream（会话收口全清 / 切 turn 前重建旧流）
pub async fn del(pool: &Pool, conversation_id: i64) -> anyhow::Result<()> {
    with_timeout(async {
        let key = turn_stream_key(conversation_id);
        let mut conn = pool.get().await?;
        redis::cmd("DEL").arg(key).query_async::<i64>(&mut conn).await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
}

/// 将 turn stream 的 TTL 置为指定秒数（ADR-051：turn 落库后置短 TTL 自然过期）
///
/// - 语义为"让 Redis 到期自动回收"，替代立即 DEL，给 gateway 留出读走收尾事件的窗口；
/// - key 不存在时 EXPIRE 返回 0（无副作用，静默成功、幂等）；
/// - 异常场景下由既有兜底 TTL（见 [`xadd`]）复核回收。
pub async fn set_expire(pool: &Pool, conversation_id: i64, secs: u64) -> anyhow::Result<()> {
    with_timeout(async {
        let key = turn_stream_key(conversation_id);
        let mut conn = pool.get().await?;
        redis::cmd("EXPIRE")
            .arg(&key)
            .arg(secs)
            .query_async::<i64>(&mut conn)
            .await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
}

/// 判定 turn stream 是否存在（未落盘区间暗号）
pub async fn exists(pool: &Pool, conversation_id: i64) -> anyhow::Result<bool> {
    with_timeout(async {
        let key = turn_stream_key(conversation_id);
        let mut conn = pool.get().await?;
        let n = redis::cmd("EXISTS")
            .arg(key)
            .query_async::<i64>(&mut conn)
            .await?;
        Ok::<_, anyhow::Error>(n > 0)
    })
    .await
}

/// 写 run_meta（run 开始/首条 RUN_STARTED 时）+ 短 TTL 兜底
pub async fn set_run_meta(pool: &Pool, conversation_id: i64, meta: &RunMeta) -> anyhow::Result<()> {
    let json = serde_json::to_string(meta)?;
    with_timeout(async {
        let key = run_meta_key(conversation_id);
        let mut conn = pool.get().await?;
        redis::cmd("SET")
            .arg(&key)
            .arg(&json)
            .query_async::<()>(&mut conn)
            .await?;
        let _ = redis::cmd("EXPIRE")
            .arg(&key)
            .arg(TURN_STREAM_TTL_SECS)
            .query_async::<i64>(&mut conn)
            .await;
        Ok::<_, anyhow::Error>(())
    })
    .await
}

/// 读 run_meta（gateway 构造 RUN_STARTED 取 runId）
pub async fn get_run_meta(pool: &Pool, conversation_id: i64) -> anyhow::Result<Option<RunMeta>> {
    with_timeout(async {
        let key = run_meta_key(conversation_id);
        let mut conn = pool.get().await?;
        let raw: Option<String> = redis::cmd("GET")
            .arg(&key)
            .query_async(&mut conn)
            .await?;
        Ok::<_, anyhow::Error>(match raw {
            Some(s) => Some(serde_json::from_str(&s)?),
            None => None,
        })
    })
    .await
}

/// 删 run_meta（RUN_FINISHED / RUN_ERROR / 会话停止）
pub async fn del_run_meta(pool: &Pool, conversation_id: i64) -> anyhow::Result<()> {
    with_timeout(async {
        let key = run_meta_key(conversation_id);
        let mut conn = pool.get().await?;
        redis::cmd("DEL").arg(key).query_async::<i64>(&mut conn).await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
}

/// 给 turn stream 附加 TTL 兜底（供调用方在需要时显式延长）
#[allow(dead_code)]
pub async fn touch_ttl(pool: &Pool, conversation_id: i64) -> anyhow::Result<()> {
    with_timeout(async {
        let key = turn_stream_key(conversation_id);
        let mut conn = pool.get().await?;
        redis::cmd("EXPIRE")
            .arg(key)
            .arg(TURN_STREAM_TTL_SECS)
            .query_async::<i64>(&mut conn)
            .await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
}

/// 从单条 turn stream 事件 JSON 载荷中解析 turn 坐标（ADR-051 混流过滤 / 诊断用）
///
/// - 载荷为 AG-UI 信封（[`AguiEnvelope`](crate::shared::schema::agui::AguiEnvelope)）序列化，
///   顶层为 `{"event":{...},"sequence":N,"session_id":S,"turn":T}`；
/// - 尽力解析：字段缺失 / 类型不符返回 `None`（视为"未知 turn"，调用方按保守策略过滤）。
pub fn event_turn(event_json: &str) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_str(event_json).ok()?;
    match v.get("turn") {
        Some(serde_json::Value::Number(n)) => n.as_u64(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    //! turn_stream 原语测试按 test-rule 归口至 src/test，此处不散落用例
}