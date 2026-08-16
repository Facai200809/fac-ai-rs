//! RunCancel 令牌语义与 watcher 生命周期测试（ADR-025 步骤 7）。
//!
//! 不连 Redis：令牌部分可纯内存验证；watcher 生命周期用懒连接池
//! （deadpool 构造不建立连接）验证 RAII 中止——真正 Redis 交互归集成冒烟。

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use crate::agent::cancel::RunCancel;
use crate::shared::redis::cancel::cancel_key;

/// 构造懒连接池（不实际连接 Redis——deadpool 池按需建连）
fn make_pool() -> deadpool_redis::Pool {
    let cfg = deadpool_redis::Config::from_url("redis://127.0.0.1:6379/15");
    cfg.create_pool(Some(deadpool_redis::Runtime::Tokio1))
        .expect("创建测试池失败")
}

// ── 令牌语义（纯内存）──

#[test]
fn 令牌_初始未置位() {
    let cancel = RunCancel::new(make_pool(), 42);
    assert!(!cancel.is_requested(), "新构造的 RunCancel 令牌应为未置位");
}

#[test]
fn 令牌_置位后请求停止() {
    let cancel = RunCancel::new(make_pool(), 42);
    // 模拟 watcher 置位路径（token.store(true)）
    cancel.token().store(true, Ordering::Relaxed);
    assert!(cancel.is_requested(), "令牌置位后 is_requested 应为 true");
}

#[test]
fn 令牌_多实例互不影响() {
    // 每个 RunCancel 独立令牌——run 间无残留（设计要点 2：令牌随实例销毁）
    let a = RunCancel::new(make_pool(), 1);
    let b = RunCancel::new(make_pool(), 2);
    a.token().store(true, Ordering::Relaxed);
    assert!(a.is_requested());
    assert!(!b.is_requested(), "其他 RunCancel 实例令牌不应受影响");
}

// ── watcher 生命周期 ──

#[tokio::test]
async fn watcher_守卫drop中止任务() {
    let cancel = Arc::new(RunCancel::new(make_pool(), 42));
    let handle = {
        let guard = cancel.spawn_watcher();
        let h = guard.handle.clone();
        drop(guard); // RAII：Drop 触发 abort
        h
    };
    // 等待运行时处理 abort（watcher 循环无真实 Redis，正常会持续轮询直至被中止）
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        handle.is_finished(),
        "WatchGuard Drop 后 watcher 任务应被中止"
    );
}

#[tokio::test]
async fn watcher_存活时不中止任务() {
    let cancel = Arc::new(RunCancel::new(make_pool(), 42));
    let handle = {
        let guard = cancel.spawn_watcher();
        let h = guard.handle.clone();
        // 不 drop guard——watcher 保持运行
        std::mem::forget(guard);
        h
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!handle.is_finished(), "守卫存活时 watcher 任务应继续运行");
    handle.abort(); // 清理
}

// ── key 构造 ──

#[test]
fn 取消标志key_格式() {
    assert_eq!(cancel_key(42), "agent:cancel:42");
    assert_eq!(cancel_key(0), "agent:cancel:0");
}

// ── 令牌置位后安全点短路（供 LoopEngine 无 cancel 时的等价行为参照）──

#[test]
fn 令牌_初始未置位时与none等价() {
    // RunCancel 未装配（engine.cancel = None）时 cancel_requested 恒 false；
    // 本用例验证 RunCancel 自身初始状态同 false——两模式行为对齐的单元层依据
    let cancel = RunCancel::new(make_pool(), 7);
    assert!(!cancel.is_requested());
}
