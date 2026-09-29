//! 数据库连接池管理——全局单例池。
//!
//! 进程内同一数据库 URL + 同一 tokio runtime 只建一个连接池，全部调用方共享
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
use tokio::runtime::{Handle, Id};

use crate::shared::config::loader::DatabaseConfig;

/// 全局连接池缓存（key = 数据库 URL + 创建方 runtime 标识）
///
/// `DatabaseConnection` 内部是 Arc 共享，clone 即为同池引用。
/// 锁仅在查/插 HashMap 时短暂持有，不跨越网络 await。
///
/// **key 为什么必须带 runtime 标识**：`Database::connect` 会把连接维护任务
/// （`min_connections` 补齐 / 空闲回收 / `max_lifetime` 重建）spawn 到调用方
/// **当前**的 tokio runtime 上——池与该 runtime 同生共死。而本缓存是进程级 static：
/// 若只按 URL 缓存，一个 runtime 关停后（池内连接与维护任务全部作废），下一个调用方
/// 拿到的仍是那个「只剩死 socket 且已无法补建」的池，`test_before_acquire(true)`
/// 逐个探测失败后卡满 `acquire_timeout`，报 `ConnectionAcquire(Timeout)`。
///
/// 生产进程只有一个长生命周期 runtime，带上标识后行为与只按 URL 缓存完全一致；
/// 而 `tokio::test` 宏会给**每个**测试用例各建一个 runtime——带上标识，它们才能
/// 各拿各的池、互不污染。
/// `Id` 由 tokio 全局计数器分配、不复用，故不会出现「新 runtime 命中旧池」。
static POOL_CACHE: LazyLock<Mutex<HashMap<(String, Option<Id>), DatabaseConnection>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 建立（或复用）数据库连接池
///
/// - 同一 URL 已缓存 → 直接返回共享池（clone）
/// - 未缓存 → 创建新池并缓存（`min_connections` 保持常驻连接，避免冷启动建连）
pub async fn connect(cfg: &DatabaseConfig) -> anyhow::Result<DatabaseConnection> {
    let url = cfg.url();
    // runtime 标识取不到时退回 `None`（即旧的纯 URL 行为），不 panic——
    // `connect` 是 async 函数，正常必然在 runtime 内被调用。
    let key = (url.clone(), Handle::try_current().ok().map(|h| h.id()));

    // 已缓存 → 直接复用（锁被污染时取内部值继续，容错）
    if let Some(db) = POOL_CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(db.clone());
    }

    let mut opt = sea_orm::ConnectOptions::new(url.clone());
    opt.max_connections(cfg.max_connections)
        .min_connections(2) // 保持常驻连接：避免高频建连（远程网络 RTT 高时尤其重要）
        .acquire_timeout(Duration::from_secs(10)) // 池忙时快速失败，不无限等待
        .connect_timeout(Duration::from_secs(10))
        // idle_timeout 须短于典型 NAT/防火墙断连时间（60~120s），
        // 否则空闲连接在被回收前就已被网络设备静默断开，沦为僵尸连接。
        .idle_timeout(Some(Duration::from_secs(120)))
        // max_lifetime 强制连接定期重建，是僵尸连接的最终兜底——
        // 无论是否空闲，存活超过此值的连接一律销毁重建。
        // 不设则连接永不过期，远程网络下半开 TCP 连接会无限堆积，
        // 最终池中全是僵尸导致 acquire_timeout 超时。
        .max_lifetime(Some(Duration::from_secs(300)))
        // 获取连接前执行 SELECT 1 健康检查，僵尸连接在此被淘汰。
        .test_before_acquire(true);

    let db = Database::connect(opt).await?;
    // 仅记录 host:port，不泄露含密码的完整连接串（coding-rule.md §4）。
    tracing::info!("数据库连接成功: {}:{}", cfg.host, cfg.port);

    // 缓存（同一 runtime 内并发重复建池时后写覆盖，均可用）
    POOL_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, db.clone());
    Ok(db)
}
