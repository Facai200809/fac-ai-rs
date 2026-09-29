//! Redis 连接池管理——全局单例池。
//!
//! 进程内同一 Redis URL + 同一 tokio runtime 只建一个池，全部调用方共享
//! （REPL 会话 / RedisStreamSink 发布 / gateway 统一复用）。
//!
//! # 历史问题（修复背景）
//! 旧实现每次 `create_pool()` 都新建独立池：REPL 每次切换会话都会产生新池，
//! 叠加远程网络慢导致的发布超时丢连接、反复重建，加剧本地端口耗尽
//! （`os error 49`）。全局缓存 + 显式超时后，连接数收敛、等待上限可控。

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use deadpool_redis::{Config, Pool, Runtime, Timeouts};
use tokio::runtime::{Handle, Id};

use crate::shared::config::loader::RedisConfig;

/// 全局连接池缓存（key = Redis URL + 创建方 runtime 标识）
///
/// **key 为什么必须带 runtime 标识**：与 [`crate::shared::db::connector`] 同源——
/// deadpool 池（`Runtime::Tokio1`）的建连 / 回收任务 spawn 在调用方**当前**的 tokio
/// runtime 上，池与该 runtime 同生共死。而本缓存是进程级 static：若只按 URL 缓存，
/// 一个 runtime 关停后，下一个调用方拿到的仍是那个「任务已死、连接已作废」的池。
/// （`src/test/integration/chat_stop_smoke.rs` 里的共享运行时 `RT` 就是为绕开这一点而设。）
///
/// 生产进程只有一个长生命周期 runtime，带上标识后行为与只按 URL 缓存完全一致；
/// `Id` 由 tokio 全局计数器分配、不复用，故不会出现「新 runtime 命中旧池」。
static POOL_CACHE: LazyLock<Mutex<HashMap<(String, Option<Id>), Pool>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 创建（或复用）Redis 连接池。
///
/// - 同一 URL 已缓存 → 直接返回共享池（clone）
/// - 未缓存 → 创建新池并缓存；池参数显式设置超时（wait/create/recycle 各 5s），
///   避免远程 Redis 慢时无限等待
///
/// 调用方通过 `pool.get().await?` 获取连接后执行 redis 命令。
pub fn create_pool(cfg: &RedisConfig) -> anyhow::Result<Pool> {
    let url = cfg.url();
    // runtime 标识取不到时退回 `None`（即旧的纯 URL 行为），不 panic——
    // 走到这里却没在 runtime 内的调用方，后面的 `create_pool(Tokio1)` 本来也会失败。
    let key = (url.clone(), Handle::try_current().ok().map(|h| h.id()));

    // 已缓存 → 直接复用（锁被污染时取内部值继续，容错）
    if let Some(pool) = POOL_CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(pool.clone());
    }

    let pool_cfg = Config::from_url(&url);
    // 显式池参数：等待/建连/回收超时各 5s（默认无超时，远程 Redis 慢时会无限挂起）
    let mut pool_config = pool_cfg.get_pool_config();
    pool_config.max_size = 10;
    pool_config.timeouts = Timeouts {
        wait: Some(Duration::from_secs(5)),
        create: Some(Duration::from_secs(5)),
        recycle: Some(Duration::from_secs(5)),
    };
    let pool_cfg = Config {
        url: Some(url.clone()),
        pool: Some(pool_config),
        ..pool_cfg
    };
    let pool = pool_cfg
        .create_pool(Some(Runtime::Tokio1))
        .map_err(|e| anyhow::anyhow!("创建 Redis 连接池失败: {e}"))?;

    // 仅记录 host:port，不泄露含密码的完整连接串（coding-rule.md §4）。
    tracing::info!("Redis 连接池已创建: {}:{}", cfg.host, cfg.port);

    POOL_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, pool.clone());
    Ok(pool)
}
