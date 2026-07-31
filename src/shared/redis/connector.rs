//! Redis 连接池管理。
//!
//! 基于 deadpool-redis 提供连接池，调用方通过 `pool.get().await?` 获取连接后
//! 即可执行 redis 命令。连接 URL 由 [`RedisConfig::url()`] 构造，密码已做
//! percent-encoding 处理。

use deadpool_redis::{Config, Pool, Runtime};

use crate::shared::config::loader::RedisConfig;

/// 创建 Redis 连接池。
///
/// 连接池基于 [`RedisConfig::url()`] 构造，内部按需创建连接，
/// 调用方通过 `pool.get().await?` 获取连接后执行 redis 命令。
///
/// # 示例
///
/// ```ignore
/// let pool = connector::create_pool(&cfg.redis)?;
/// let mut conn = pool.get().await?;
/// redis::cmd("SET").arg("key").arg("value").query_async(&mut conn).await?;
/// ```
pub fn create_pool(cfg: &RedisConfig) -> anyhow::Result<Pool> {
    let url = cfg.url();
    let pool_cfg = Config::from_url(&url);
    let pool = pool_cfg
        .create_pool(Some(Runtime::Tokio1))
        .map_err(|e| anyhow::anyhow!("创建 Redis 连接池失败: {e}"))?;

    // 仅记录 host:port，不泄露含密码的完整连接串（coding-rule.md §4）。
    tracing::info!("Redis 连接池已创建: {}:{}", cfg.host, cfg.port);
    Ok(pool)
}
