//! Redis publisher 测试——channel 命名规则。
//!
//! `stream_channel` 是纯逻辑函数，可完整单测。
//! `publish` 需活体 redis 连接，不在单元测试范围。

use crate::shared::redis::publisher::stream_channel;

#[test]
fn 流式channel_正整数id_格式正确() {
    let channel = stream_channel(42);
    assert_eq!(channel, "agent:stream:42");
}

#[test]
fn 流式channel_零id_格式正确() {
    let channel = stream_channel(0);
    assert_eq!(channel, "agent:stream:0");
}

#[test]
fn 流式channel_负数id_格式正确() {
    // i64 可以是负数，format! 正常处理
    let channel = stream_channel(-1);
    assert_eq!(channel, "agent:stream:-1");
}

#[test]
fn 流式channel_雪花id_格式正确() {
    // 雪花 ID 是较大的 i64 正整数
    let channel = stream_channel(1893847263488454656);
    assert_eq!(channel, "agent:stream:1893847263488454656");
}

#[test]
fn 流式channel_不同id生成不同channel() {
    let ch1 = stream_channel(1);
    let ch2 = stream_channel(2);
    assert_ne!(ch1, ch2);
}
