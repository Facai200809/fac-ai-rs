//! 按进程角色偏移雪花 `node_id` 的单元测试（ADR-050 教训 / ADR-057 决策 11，plan 057-058 步骤 07）。
//!
//! 守的不变量：**三个角色的 `node_id` 对任意合法配置值都两两不等**——
//! Gateway `+0`、Worker `+8`、OpenGateway `+16`。
//!
//! 为什么必须由测试守：`init_snowflake` 底层是 `OnceLock::set`，进程内只能初始化一次，
//! 故无法调用 `init_snowflake_per_role` 反复验证；而偏移量退化（例如把
//! `OPEN_NODE_OFFSET` 误写成 `WORKER_NODE_OFFSET`）**不会有任何编译错误**，
//! 表现是「open 与 worker 共用 DB 时产出相同 ID → 落库撞 `chat_messages_pkey`（偶发 500）」。
//! 这类静默退化只有断言能拦住，grep 级核验（步骤 09 的不变量 7）拦不住。
//!
//! - 偏移量取值固定（改常量 = 改协议，必须显式确认）
//! - 全配置域覆盖下的两两不等
//! - 结果恒落在 5 位 node 字段的合法域 `0..=31`（`rem_euclid` 而非 `+`）
//!
//! **已知覆盖边界（不假装已覆盖）**：本文件测的是纯函数 `offset_node_id` 本身，
//! **测不到**「`init_snowflake_per_role` 确实把它的返回值交给了 `init_snowflake`」这一层接线
//! ——因为 `init_snowflake` 是 `OnceLock::set`，在单测里调用会污染同进程的全局 ID 生成器
//! （其它用例依赖其未初始化状态），代价大于收益。该接线层是 3 行直通代码，靠 code review 守。

use crate::cli::{Commands, offset_node_id};

/// 参与 ID 空间隔离的三个角色（`offset_node_id` 的 `_` 分支覆盖其余命令，取值为配置原值）。
fn roles() -> [Commands; 3] {
    [Commands::Gateway, Commands::Worker, Commands::OpenGateway]
}

// ── 偏移量取值 ──

#[test]
fn 三角色偏移量分别为0_8_16() {
    assert_eq!(offset_node_id(0, &Commands::Gateway), 0);
    assert_eq!(offset_node_id(0, &Commands::Worker), 8);
    assert_eq!(offset_node_id(0, &Commands::OpenGateway), 16);
}

#[test]
fn 非worker_open命令保持配置原值() {
    // ADR-050 决策 2 的口径是「Gateway 及其余命令 → 配置原值」——不含「不写库」这类限定，
    // 故这里取 Gateway 与两个维护类命令做代表，断言它们一律不加偏移。
    for command in [Commands::Gateway, Commands::Migration, Commands::DocMcpServer] {
        for base in [0, 7, 31] {
            assert_eq!(offset_node_id(base, &command), base, "base={base}");
        }
    }
}

// ── 两两不等（本文件的核心断言）──

#[test]
fn 三角色node位在任何配置值下两两不等() {
    // base 覆盖配置值的全部合法域 0..=31（node 只有 5 位）；取模后仍落在同一域
    for base in 0..32 {
        let list = roles();
        for i in 0..list.len() {
            for j in (i + 1)..list.len() {
                let a = offset_node_id(base, &list[i]);
                let b = offset_node_id(base, &list[j]);
                assert_ne!(
                    a, b,
                    "base={base} 时角色 {} 与 {} 的 node_id 相同（{a}）——共用 ID 空间会产生重复主键",
                    i, j
                );
            }
        }
    }
}

// ── 值域 ──

#[test]
fn 偏移后恒落在node字段合法域内() {
    // `rem_euclid` 而非 `+`：配置值贴近上界（乃至越界）时相加会溢出 5 位字段
    for base in [-33, -1, 0, 15, 31, 32, 63, 100] {
        for command in [Commands::Worker, Commands::OpenGateway] {
            let node_id = offset_node_id(base, &command);
            assert!(
                (0..32).contains(&node_id),
                "base={base} 偏移后 node_id={node_id} 越出 0..=31"
            );
        }
    }
}

#[test]
fn 偏移量是模32的循环移位() {
    // 边界语义固定：base=31 时 worker → 7、open → 15（31+8=39, 39-32=7）
    assert_eq!(offset_node_id(31, &Commands::Worker), 7);
    assert_eq!(offset_node_id(31, &Commands::OpenGateway), 15);
}
