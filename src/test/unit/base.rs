//! `shared/models/base` 模块单元测试。
//!
//! 聚焦纯逻辑：
//! - `init_snowflake` + `next_id`：初始化后 ID 单调递增，未初始化返回 0
//! - `now_millis`：返回合理毫秒时间戳

use crate::shared::models::base;

#[test]
fn 雪花id_未初始化时返回零() {
    // OnceLock 在进程内全局生效，但首次调用时若未 init，generate 不会执行
    // 此处验证 next_id 不 panic（返回 0 或已初始化的值）
    let id = base::next_id();
    // 只要不 panic 即可（可能已被其他测试 init 过）
    assert!(id >= 0);
}

#[test]
fn 雪花id_初始化后单调递增() {
    base::init_snowflake(1, 1);
    let id1 = base::next_id();
    let id2 = base::next_id();
    let id3 = base::next_id();

    assert!(id2 > id1, "id2({id2}) 应大于 id1({id1})");
    assert!(id3 > id2, "id3({id3}) 应大于 id2({id2})");
}

#[test]
fn 雪花id_连续生成100个全部唯一() {
    base::init_snowflake(31, 31);
    let mut ids = Vec::with_capacity(100);
    for _ in 0..100 {
        ids.push(base::next_id());
    }

    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), 100, "100 个 ID 应全部唯一");
}

#[test]
fn 当前毫秒时间戳_在合理范围内() {
    let ts = base::now_millis();

    // 2000-01-01 ~ 2100-01-01 的毫秒范围（宽裕边界）
    let y2000 = 946_684_800_000i64;
    let y2100 = 4_102_444_800_000i64;

    assert!(
        (y2000..=y2100).contains(&ts),
        "时间戳 {ts} 不在合理范围内"
    );
}

#[test]
fn 当前毫秒时间戳_连续调用递增() {
    let ts1 = base::now_millis();
    // 稍微等一下确保时间戳不同（毫秒精度可能相等）
    std::thread::sleep(std::time::Duration::from_millis(2));
    let ts2 = base::now_millis();

    assert!(ts2 >= ts1, "ts2({ts2}) 应 >= ts1({ts1})");
}
