//! MCP 扩展层单元测试（ADR-009）—— schema 序列化 / CLI 校验。
//!
//! McpTool call 和 DB CRUD 需活体资源，标记 #[ignore] 或放入 test/tmp/。

use crate::shared::schema::mcp::{McpAuthType, McpServerMeta, McpServerStatus};

// ── McpAuthType 序列化与转换 ──────────────────────────────────

#[test]
fn mcp_auth_type_to_db_str_往返() {
    for auth in [
        McpAuthType::None,
        McpAuthType::Bearer,
        McpAuthType::ApiKey,
    ] {
        let db_str = auth.to_db_str();
        let restored = McpAuthType::from_db_str(db_str);
        assert_eq!(restored, Some(auth), "auth_type 往返不一致：{db_str}");
    }
}

#[test]
fn mcp_auth_type_from_db_str_未知值默认none() {
    assert_eq!(McpAuthType::from_db_str("invalid"), None);
    assert_eq!(McpAuthType::from_db_str(""), None);
}

// ── McpServerStatus 序列化与转换 ──────────────────────────────

#[test]
fn mcp_server_status_to_db_str_往返() {
    for status in [
        McpServerStatus::Unknown,
        McpServerStatus::Connected,
        McpServerStatus::Failed,
    ] {
        let db_str = status.to_db_str();
        let restored = McpServerStatus::from_db_str(db_str);
        assert_eq!(restored, status, "status 往返不一致：{db_str}");
    }
}

#[test]
fn mcp_server_status_from_db_str_未知值默认unknown() {
    assert_eq!(
        McpServerStatus::from_db_str("invalid"),
        McpServerStatus::Unknown
    );
}

#[test]
fn mcp_server_status_default_is_unknown() {
    assert_eq!(McpServerStatus::default(), McpServerStatus::Unknown);
}

// ── McpServerMeta 构造 ────────────────────────────────────────

#[test]
fn mcp_server_meta_默认构造() {
    let meta = McpServerMeta {
        name: "test-server".to_string(),
        description: "测试 server".to_string(),
        endpoint: "https://example.com/mcp".to_string(),
        transport: "streamable_http".to_string(),
        auth_type: McpAuthType::Bearer,
        enabled: true,
        status: McpServerStatus::Unknown,
        last_error: None,
        last_synced_at: None,
    };

    assert_eq!(meta.name, "test-server");
    assert_eq!(meta.auth_type, McpAuthType::Bearer);
    assert!(meta.enabled);
    assert_eq!(meta.status, McpServerStatus::Unknown);
}
