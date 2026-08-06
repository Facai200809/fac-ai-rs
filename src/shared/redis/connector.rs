//! Redis 连接池管理——全局单例池。
//!
//! 进程内同一 Redis URL 只建一个池，全部调用方共享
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

use crate::shared::config::loader::RedisConfig;

/// 全局连接池缓存（key = Redis URL）
static POOL_CACHE: LazyLock<Mutex<HashMap<String, Pool>>> =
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

    // 已缓存 → 直接复用（锁被污染时取内部值继续，容错）
    if let Some(pool) = POOL_CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&url) {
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
        .insert(url, pool.clone());
    Ok(pool)
}
