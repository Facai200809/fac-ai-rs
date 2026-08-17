//! `mcp_server::is_loopback_host` 测试——host 回环判定（方案 B 安全基线）。
//!
//! 覆盖：`127.0.0.1` / `::1` / `localhost` 回环；`0.0.0.0` / `::` / 具体内网 IP 非回环；
//! 空串 / 畸形 host 归非回环（保守处理）。

use crate::mcp_server::is_loopback_host;

#[test]
fn 回环host_保持默认校验() {
    assert!(is_loopback_host("127.0.0.1"));
    assert!(is_loopback_host("::1"));
    assert!(is_loopback_host("localhost"));
}

#[test]
fn 非回环host_自动放开Host校验() {
    assert!(!is_loopback_host("0.0.0.0"));
    assert!(!is_loopback_host("::"));
    assert!(!is_loopback_host("192.168.1.10"));
    assert!(!is_loopback_host("10.0.0.5"));
}

#[test]
fn 空串与畸形host_按非回环保守处理() {
    assert!(!is_loopback_host(""));
    assert!(!is_loopback_host("not-a-host"));
    assert!(!is_loopback_host("127.0.0.1:8081"), "带端口不匹配字面量，保守按非回环");
}
