//! 数据库连接池管理——全局单例池。
//!
//! 进程内同一数据库 URL 只建一个连接池，全部调用方共享
//! （REPL 多会话 / gateway / admin / migration 统一复用）。
//!
//! # 历史问题（修复背景）
//! 旧实现每次 `connect()` 都新建独立连接池：REPL 每次 `use` / `new-persist`
//! 都会产生新池，多池并存 + 远程网络慢导致连接频繁失效重建，
//! 最终本地端口耗尽（`os error 49: Can't assign requested address`）与
//! 超长等待（INSERT 阻塞 111s+）。全局缓存后连接数收敛为单池规模。

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use sea_orm::{Database, DatabaseConnection};

use crate::shared::config::loader::DatabaseConfig;

/// 全局连接池缓存（key = 数据库 URL）
///
/// `DatabaseConnection` 内部是 Arc 共享，clone 即为同池引用。
/// 锁仅在查/插 HashMap 时短暂持有，不跨越网络 await。
static POOL_CACHE: LazyLock<Mutex<HashMap<String, DatabaseConnection>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 建立（或复用）数据库连接池
///
/// - 同一 URL 已缓存 → 直接返回共享池（clone）
/// - 未缓存 → 创建新池并缓存（`min_connections` 保持常驻连接，避免冷启动建连）
pub async fn connect(cfg: &DatabaseConfig) -> anyhow::Result<DatabaseConnection> {
    let url = cfg.url();

    // 已缓存 → 直接复用（锁被污染时取内部值继续，容错）
    if let Some(db) = POOL_CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&url) {
        return Ok(db.clone());
    }

    let mut opt = sea_orm::ConnectOptions::new(url.clone());
    opt.max_connections(cfg.max_connections)
        .min_connections(2) // 保持常驻连接：避免高频建连（远程网络 RTT 高时尤其重要）
        .acquire_timeout(Duration::from_secs(10)) // 池忙时快速失败，不无限等待
        .connect_timeout(Duration::from_secs(10))
        .idle_timeout(Duration::from_secs(300));

    let db = Database::connect(opt).await?;
    // 仅记录 host:port，不泄露含密码的完整连接串（coding-rule.md §4）。
    tracing::info!("数据库连接成功: {}:{}", cfg.host, cfg.port);

    // 缓存（并发重复建池时后写覆盖，均可用）
    POOL_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(url, db.clone());
    Ok(db)
}
