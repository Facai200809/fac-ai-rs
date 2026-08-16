//! Redis 取消标志原语——ADR-025 协作式停止的信号载体。
//!
//! key 规则：`agent:cancel:{conversation_id}`（与 stream channel `agent:stream:{id}` 前缀风格一致）。
//! 生命周期：Gateway POST /chat 入队清除 → POST /chat/stop 写入 → run 入口原子 DEL 消费
//!          → 每轮循环头检查（经 agent 层令牌，见 `crate::agent::cancel`）→ run 收口删除（卫生性清理）。
//! 与 conversation.status 状态机完全解耦：checkpoint 不触碰该 key（ADR-025 决策 1）。
//!
//! 失败语义分层（对齐 ADR-025 负面后果）：
//! - `set_cancel_flag` 失败 → 调用方报 5xx（写入是用户意图表达，失败必须告知）
//! - `consume_cancel_flag` 失败 → 调用方 fail-open（run 不受影响继续）
//! - `clear_cancel_flag` / `cancel_flag_exists` 失败 → 仅 warn 日志（卫生性动作不阻断）

use deadpool_redis::Pool;

/// 取消标志 TTL 秒数（卫生性兜底，防 worker 崩溃悬挂；对齐 worker 的 STALE_THRESHOLD_SECS = 1800）
pub const CANCEL_TTL_SECS: u64 = 1800;

/// 构造取消标志 key：`agent:cancel:{conversation_id}`
///
/// # 示例
/// ```ignore
/// use crate::shared::redis::cancel::cancel_key;
/// assert_eq!(cancel_key(42), "agent:cancel:42");
/// ```
pub fn cancel_key(conversation_id: i64) -> String {
    format!("agent:cancel:{conversation_id}")
}

/// 写入取消标志：SET key "1" EX {CANCEL_TTL_SECS}
///
/// 幂等：重复写入覆盖同值；TTL 每次写入刷新（stop 重试延长兜底窗口）。
/// 失败语义：返回 Err → 调用方（/chat/stop）映射 5xx（ADR-025 负面后果：Redis 故障时停止信号不可达）。
pub async fn set_cancel_flag(pool: &Pool, conversation_id: i64) -> anyhow::Result<()> {
    let key = cancel_key(conversation_id);
    let fut = async {
        let mut conn = pool.get().await?;
        redis::cmd("SET")
            .arg(&key)
            .arg("1")
            .arg("EX")
            .arg(CANCEL_TTL_SECS)
            .query_async::<()>(&mut conn)
            .await?;
        Ok::<_, anyhow::Error>(())
    };
    // 超时保护：远程 Redis 网络慢/闪断时，等待上限 5s（复用 publisher 的 timeout 包装模式）
    // timeout 返回 Result<Result<(), anyhow::Error>, Elapsed>，map_err + ? 剥掉外层后
    // 剩余 anyhow::Result<()> 作为函数尾表达式返回（对齐 publisher::publish 的写法）
    tokio::time::timeout(std::time::Duration::from_secs(5), fut)
        .await
        .map_err(|_| anyhow::anyhow!("Redis SET 超时（5s）"))?
}

/// 清除取消标志：DEL key（入队清除决策 8 / 收口删除卫生性清理）
///
/// 幂等：key 不存在时 DEL 成功（返回 0），不报错。
pub async fn clear_cancel_flag(pool: &Pool, conversation_id: i64) -> anyhow::Result<()> {
    let key = cancel_key(conversation_id);
    let fut = async {
        let mut conn = pool.get().await?;
        redis::cmd("DEL")
            .arg(&key)
            .query_async::<()>(&mut conn)
            .await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), fut)
        .await
        .map_err(|_| anyhow::anyhow!("Redis DEL 超时（5s）"))?
}

/// 原子消费取消标志：GETDEL key（判定 + 清除合一，Redis 6.2+ 原子命令）
///
/// - 命中（key 存在）→ 删除并返回 true（run 入口即停，ADR-025 决策 5）
/// - 未命中 → 返回 false（正常执行）
/// - 失败语义：Redis 不可达 → 返回 Err；调用方（run 入口）按「无标志」fail-open
///   （ADR-025：Redis 故障时 run 不受影响继续）
pub async fn consume_cancel_flag(pool: &Pool, conversation_id: i64) -> anyhow::Result<bool> {
    let key = cancel_key(conversation_id);
    let fut = async {
        let mut conn = pool.get().await?;
        let hit: Option<String> = redis::cmd("GETDEL").arg(&key).query_async(&mut conn).await?;
        Ok::<_, anyhow::Error>(hit.is_some())
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), fut)
        .await
        .map_err(|_| anyhow::anyhow!("Redis GETDEL 超时（5s）"))?
}

/// 探测取消标志是否存在：EXISTS key（不消费）
///
/// 供 agent 层 watcher 轮询（`crate::agent::cancel`）：探测命中后置位进程内令牌。
/// 探测不删除 key——真正的消费/删除归入口 GETDEL / 收口 DEL。
pub async fn cancel_flag_exists(pool: &Pool, conversation_id: i64) -> anyhow::Result<bool> {
    let key = cancel_key(conversation_id);
    let fut = async {
        let mut conn = pool.get().await?;
        let n: i64 = redis::cmd("EXISTS").arg(&key).query_async(&mut conn).await?;
        Ok::<_, anyhow::Error>(n > 0)
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), fut)
        .await
        .map_err(|_| anyhow::anyhow!("Redis EXISTS 超时（5s）"))?
}
