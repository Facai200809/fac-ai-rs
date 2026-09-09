//! McpTransport 三态传输形式单元测试（ADR-041）。
//!
//! DB 列 `agent_mcp_servers.transport` 保持 String，schema 层三态枚举 `McpTransport`
//! 承担 `auto | streamable_http | sse` 的读写；未知值兜底 `Auto`（运行时探测自愈，兼容存量数据）。

use crate::shared::schema::mcp::McpTransport;

// ── to_db_str / from_db_str 往返 ───────────────────────────────

#[test]
fn 三态transport_to_db_str_往返一致() {
    for transport in [
        McpTransport::Auto,
        McpTransport::StreamableHttp,
        McpTransport::Sse,
    ] {
        let db_str = transport.to_db_str();
        let restored = McpTransport::from_db_str(db_str);
        assert_eq!(restored, transport, "transport 往返不一致：{db_str}");
    }
}

#[test]
fn to_db_str_落库字符串符合三态取值() {
    assert_eq!(McpTransport::Auto.to_db_str(), "auto");
    assert_eq!(McpTransport::StreamableHttp.to_db_str(), "streamable_http");
    assert_eq!(McpTransport::Sse.to_db_str(), "sse");
}

// ── 未知值兜底 Auto（运行时探测自愈）──────────────────────────

#[test]
fn from_db_str_未知值兜底auto() {
    assert_eq!(
        McpTransport::from_db_str("invalid"),
        McpTransport::Auto,
        "未知 transport 值应兜底 Auto 容忍存量数据"
    );
    assert_eq!(McpTransport::from_db_str(""), McpTransport::Auto);
    // 历史 Streamable-only 阶段的存量值仍可被显式解析
    assert_eq!(
        McpTransport::from_db_str("streamable_http"),
        McpTransport::StreamableHttp
    );
    assert_eq!(McpTransport::from_db_str("sse"), McpTransport::Sse);
}

#[test]
fn default_为auto_运行时探测() {
    assert_eq!(McpTransport::default(), McpTransport::Auto);
}

// ── serde JSON 序列化（rename_all = snake_case，API / 配置对齐）────

#[test]
fn serde_序列化_三态snake_case() {
    assert_eq!(
        serde_json::to_value(McpTransport::Sse).unwrap(),
        serde_json::json!("sse")
    );
    assert_eq!(
        serde_json::to_value(McpTransport::StreamableHttp).unwrap(),
        serde_json::json!("streamable_http")
    );
    assert_eq!(
        serde_json::to_value(McpTransport::Auto).unwrap(),
        serde_json::json!("auto")
    );
}

#[test]
fn serde_反序列化_接受snake_case() {
    assert_eq!(
        serde_json::from_value::<McpTransport>(serde_json::json!("sse")).unwrap(),
        McpTransport::Sse
    );
    assert_eq!(
        serde_json::from_value::<McpTransport>(serde_json::json!("streamable_http")).unwrap(),
        McpTransport::StreamableHttp
    );
}