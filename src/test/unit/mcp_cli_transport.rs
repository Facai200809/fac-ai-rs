//! CLI `parse_transport` 传输形式解析单元测试（计划 27 步骤 6，ADR-041）。
//!
//! 目标：`--transport` 参数读宽写严——合法值 `auto / streamable_http / sse`
//! （含连字符别名 `streamable-http`）解析为对应三态；非法值直接报错指引。

use crate::cli::mcp::parse_transport;
use crate::shared::schema::mcp::McpTransport;

#[test]
fn 合法值_auto_streamablehttp_sse_正确解析() {
    assert_eq!(parse_transport("auto").unwrap(), McpTransport::Auto);
    assert_eq!(
        parse_transport("streamable_http").unwrap(),
        McpTransport::StreamableHttp
    );
    assert_eq!(parse_transport("sse").unwrap(), McpTransport::Sse);
}

#[test]
fn 连字符别名_streamable_http_兼容() {
    assert_eq!(
        parse_transport("streamable-http").unwrap(),
        McpTransport::StreamableHttp
    );
}

#[test]
fn 大小写不敏感() {
    assert_eq!(parse_transport("SSE").unwrap(), McpTransport::Sse);
    assert_eq!(parse_transport("Auto").unwrap(), McpTransport::Auto);
    assert_eq!(
        parse_transport("STREAMABLE_HTTP").unwrap(),
        McpTransport::StreamableHttp
    );
}

#[test]
fn 非法值直接报错并含可选值提示() {
    let err = parse_transport("grpc").unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("不支持的传输形式"), "报错应指明非法：{msg}");
    assert!(
        msg.contains("auto / streamable_http / sse"),
        "报错应包含可选值指引：{msg}"
    );
}