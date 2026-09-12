//! MCP 扩展层单元测试（ADR-009）—— schema 序列化 / CLI 校验。
//!
//! McpTool call 和 DB CRUD 需活体资源，标记 #[ignore] 或放入 test/tmp/。

use crate::agent::external::mcp::tool::{mcp_tool_name, remote_declares_comment, strip_comment};
use crate::shared::schema::mcp::{
    McpAuthType, McpServerMeta, McpServerStatus, McpTransport,
};
use serde_json::json;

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

// ── McpTool 命名空间前缀 ───────────────────────────────────

#[test]
fn mcp_tool_name_带命名空间前缀() {
    let name = mcp_tool_name("zhi-pu-web-search", "webSearchPro");
    assert_eq!(name, "mcp__zhi-pu-web-search__webSearchPro");
}

#[test]
fn mcp_tool_name_不同server不同前缀() {
    let a = mcp_tool_name("server-a", "search");
    let b = mcp_tool_name("server-b", "search");
    assert_ne!(a, b, "不同 server 的同名工具应有不同注册名");
    assert!(a.starts_with("mcp__server-a__"));
    assert!(b.starts_with("mcp__server-b__"));
}

#[test]
fn mcp_tool_name_不与内置工具重名() {
    // MCP 工具即使远端名叫 finish，注册名也有前缀保护
    let name = mcp_tool_name("my-server", "finish");
    assert_ne!(name, "finish", "MCP 工具不应与内置 finish 重名");
    assert!(name.starts_with("mcp__"));
}

#[test]
fn mcp_tool_name_非法字符替换为双下划线() {
    // 远端工具名如 `data.action` 含点号，违反 LLM 工具名正则 `^[a-zA-Z0-9_-]+$`
    let name = mcp_tool_name("cy", "data.action");
    assert_eq!(name, "mcp__cy__data__action", "点号应替换为 __");
}

#[test]
fn mcp_tool_name_server段非法字符同样替换() {
    let name = mcp_tool_name("my.server", "search");
    assert_eq!(name, "mcp__my__server__search", "server 名中的点号也应替换为 __");
}

#[test]
fn mcp_tool_name_合法名保持原样() {
    let name = mcp_tool_name("zhi-pu-web-search", "webSearchPro_1");
    assert_eq!(name, "mcp__zhi-pu-web-search__webSearchPro_1");
}

// ── McpServerMeta 构造 ────────────────────────────────────────

#[test]
fn mcp_server_meta_默认构造() {
    let meta = McpServerMeta {
        name: "test-server".to_string(),
        description: "测试 server".to_string(),
        endpoint: "https://example.com/mcp".to_string(),
        transport: McpTransport::StreamableHttp,
        auth_type: McpAuthType::Bearer,
        enabled: true,
        status: McpServerStatus::Unknown,
        last_error: None,
        last_synced_at: None,
        owner_user_id: 0.into(),
        visibility: crate::shared::schema::agent::Visibility::Tenant,
    };

    assert_eq!(meta.name, "test-server");
    assert_eq!(meta.auth_type, McpAuthType::Bearer);
    assert!(meta.enabled);
    assert_eq!(meta.status, McpServerStatus::Unknown);
}

// ── MCP comment 字段剥离 / 透传（ADR-045）──────────────────────

#[test]
fn remote_declares_comment_远端声明同名字段为真() {
    assert!(remote_declares_comment(&json!({
        "type": "object",
        "properties": { "comment": { "type": "string" }, "foo": { "type": "string" } }
    })));
}

#[test]
fn remote_declares_comment_未声明为假() {
    assert!(!remote_declares_comment(&json!({
        "type": "object",
        "properties": { "foo": { "type": "string" } }
    })));
}

#[test]
fn remote_declares_comment_非object类型同名字段仍为真() {
    // 远端把 comment 声明为任意类型，存在即为真参数（不限类型，避免误剥）
    assert!(remote_declares_comment(&json!({
        "type": "object",
        "properties": { "comment": { "type": "number" } }
    })));
    assert!(remote_declares_comment(&json!({
        "type": "object",
        "properties": { "comment": { "type": "boolean" } }
    })));
}

#[test]
fn remote_declares_comment_无properties为假() {
    assert!(!remote_declares_comment(&json!({"type": "object"})));
    assert!(!remote_declares_comment(&json!({})));
}

#[test]
fn strip_comment_远端未声明时剥离平台comment() {
    let stripped = strip_comment(json!({"comment": "读取配置", "foo": 1}), false);
    assert_eq!(stripped, json!({"foo": 1}), "远端未声明 comment 时应剥离平台字段");
}

#[test]
fn strip_comment_远端声明时原样透传() {
    let forwarded = strip_comment(json!({"comment": "意图说明", "foo": 1}), true);
    assert_eq!(
        forwarded,
        json!({"comment": "意图说明", "foo": 1}),
        "远端声明同名 comment 时应原样透传"
    );
}

#[test]
fn strip_comment_非object参数原样放行() {
    assert_eq!(strip_comment(json!([]), false), json!([]));
    assert_eq!(strip_comment(json!(null), false), json!(null));
    assert_eq!(strip_comment(json!("str"), false), json!("str"));
}
