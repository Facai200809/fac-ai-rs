//! 协作式停止协调器（ADR-025 决策 2）——取消令牌 + Redis 观察 watcher。
//!
//! 信号链路：Redis 标志 `agent:cancel:{id}`（gateway /chat/stop 写入）
//!   → watcher 轮询探测（EXISTS，`crate::shared::redis::cancel`）→ 置位进程内令牌（`Arc<AtomicBool>`）
//!   → LoopEngine 轮头 / 推理后 / Provider chunk 三级安全点检查令牌。
//! 令牌只置位不清零（一次 run 生命周期内单向）；run 结束由 [`WatchGuard`] Drop 中止 watcher。
//!
//! 职责分界：入口消费（GETDEL，删除权唯一）与 watcher 探测（EXISTS，不删除）分离，
//! 保持「入口 DEL 消费的对象必为本次入队之后写入的合法停止标志」论断（ADR-025 决策 5）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use deadpool_redis::Pool;

/// watcher 轮询间隔（毫秒）——决定 chunk 级中断的响应延迟（500ms ≤ 秒级目标）
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// run 取消协调器（每 run 一份；持久化模式装配，纯内存模式为 None）
pub struct RunCancel {
    /// Redis 连接池（复用 RedisStreamSink 同池，agent → shared::redis 合法方向）
    pool: Pool,
    /// 会话 ID（取消标志 key 路由）
    conversation_id: i64,
    /// 进程内取消令牌（watcher 置位；安全点检查）
    token: Arc<AtomicBool>,
}

impl RunCancel {
    /// 构造协调器（令牌初始未置位）
    pub fn new(pool: Pool, conversation_id: i64) -> Self {
        Self {
            pool,
            conversation_id,
            token: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 令牌引用（供 LoopEngine / Provider 检查）
    pub fn token(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.token)
    }

    /// 当前是否已请求停止（轮头 / 推理后安全点用）
    pub fn is_requested(&self) -> bool {
        self.token.load(Ordering::Relaxed)
    }

    /// run 入口原子消费（ADR-025 决策 5：判定 + 清除合一，GETDEL）
    ///
    /// 命中（GETDEL 返回 true）→ 入口即停；未命中 → 正常执行。
    /// Redis 故障 → Err；调用方按「无标志」fail-open（run 不受影响继续）。
    pub async fn consume_entry(&self) -> anyhow::Result<bool> {
        crate::shared::redis::cancel::consume_cancel_flag(&self.pool, self.conversation_id).await
    }

    /// 收口删除（卫生性清理，ADR-025 决策 5）：run 正常收口路径统一 DEL
    ///
    /// best-effort：失败仅 warn 日志（TTL 兜底）。
    pub async fn cleanup(&self) -> anyhow::Result<()> {
        crate::shared::redis::cancel::clear_cancel_flag(&self.pool, self.conversation_id).await
    }

    /// 启动 watcher（轮询 Redis 标志 → 置位令牌）
    ///
    /// 返回 [`WatchGuard`]：Drop 时中止 watcher 任务（run 结束自动停）。
    /// watcher 覆盖 run 全周期——入口之后新到达的 stop 亦被观察并置位。
    pub fn spawn_watcher(self: &Arc<Self>) -> WatchGuard {
        let handle = tokio::spawn(watch_loop(Arc::clone(self)));
        WatchGuard {
            handle: Arc::new(handle),
        }
    }
}

/// watcher 生命周期守卫（RAII 中止）
///
/// run 结束（含异常 / panic 路径）时 Drop，中止后台 watcher 任务；
/// 令牌随 `RunCancel` 实例销毁，不存在跨 run 残留。
pub struct WatchGuard {
    /// watcher 任务句柄（Arc 共享——守卫 Drop 时 abort；crate 内可见供测试断言任务终止）
    pub(crate) handle: Arc<tokio::task::JoinHandle<()>>,
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        // abort watcher 任务（run 结束）
        self.handle.abort();
    }
}

/// watcher 任务循环：轮询 Redis 取消标志，命中则置位进程内令牌
///
/// 探测失败仅 warn 并继续轮询（Redis 抖动不中断）；探测不删除 key
/// （删除权只属于入口 GETDEL 与收口/入队 DEL，保持单一写删语义）。
async fn watch_loop(cancel: Arc<RunCancel>) {
    loop {
        match crate::shared::redis::cancel::cancel_flag_exists(&cancel.pool, cancel.conversation_id)
            .await
        {
            Ok(true) => cancel.token.store(true, Ordering::Relaxed),
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "取消标志探测失败（watcher 继续轮询）"),
        }
        tokio::time::sleep(CANCEL_POLL_INTERVAL).await;
    }
}
