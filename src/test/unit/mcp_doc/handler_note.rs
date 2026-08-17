//! `mcp_server::handler` 工具行为测试——get_endpoint 对旧 spec（无 x-auth 标注）附 note 提示。
//!
//! 覆盖（计划 21 步骤 7 设计要点 6 / spec/api-contract §10）：
//! 完全无标注 → `auth` 为 null 且附 note「spec 未标注鉴权」；有 `x-auth` → 不附 note。
//! 直接调用 handler 工具方法（rmcp `Parameters`/`Json` 包装均为 pub 元组结构，可构造）。

use std::sync::Arc;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::Json;

use crate::mcp_server::dto::{GetEndpointParams, ListEndpointsParams};
use crate::mcp_server::handler::{DocMcpHandler, ServerMeta};
use crate::mcp_server::spec::index::EndpointIndex;
use crate::mcp_server::spec::model::SpecDoc;
use crate::mcp_server::spec::schema_query::SchemaResolver;

/// 构造 fixture：一个无鉴权标注端点（旧 spec 形态）+ 一个带 x-auth 端点
fn fixture_spec() -> SpecDoc {
    let yaml = r#"
openapi: 3.1.0
info:
  title: Legacy
  version: 0.1.0
paths:
  /legacy/old:
    get:
      summary: 旧端点
      responses:
        '200':
          description: ok
  /auth/login:
    post:
      summary: 登录
      x-auth: public
      responses:
        '200':
          description: ok
"#;
    let v: serde_yml::Value = serde_yml::from_str(yaml).expect("测试 YAML 应可解析");
    SpecDoc::from_value(&v, "legacy.yaml", 0)
}

fn fixture_handler() -> DocMcpHandler {
    let spec = fixture_spec();
    DocMcpHandler::new(
        Arc::new(EndpointIndex::build(&spec)),
        Arc::new(SchemaResolver::new(&spec)),
        Arc::new(ServerMeta::from_spec(&spec)),
    )
}

#[tokio::test]
async fn get_endpoint_无鉴权标注_附note提示() {
    let handler = fixture_handler();
    let result = handler
        .get_endpoint(Parameters(GetEndpointParams {
            method: "GET".to_string(),
            path: "/legacy/old".to_string(),
        }))
        .await
        .expect("工具调用不应失败");
    let Json(value) = result;
    // auth 为 null（DTO Option 序列化），note 提示 spec 未标注鉴权（不臆造 public）
    assert!(value["auth"].is_null(), "auth 应为 null，实际：{value}");
    let note = value["note"].as_str().expect("应有 note 提示");
    assert!(
        note.contains("未标注鉴权"),
        "note 应提示 spec 未标注鉴权，实际：{note}"
    );
}

#[tokio::test]
async fn get_endpoint_有鉴权标注_不附note() {
    let handler = fixture_handler();
    let result = handler
        .get_endpoint(Parameters(GetEndpointParams {
            method: "POST".to_string(),
            path: "/auth/login".to_string(),
        }))
        .await
        .expect("工具调用不应失败");
    let Json(value) = result;
    assert_eq!(value["auth"], serde_json::json!("public"));
    assert!(value.get("note").is_none(), "有鉴权标注时不应附 note");
}

#[tokio::test]
async fn list_endpoints_存在无标注端点_顶层附note() {
    let handler = fixture_handler();
    // 全量枚举（fixture 含无标注的 /legacy/old）→ 顶层附 note 提示
    let result = handler
        .list_endpoints(Parameters(ListEndpointsParams {
            tag: None,
            path: None,
            method: None,
            keyword: None,
            limit: 50,
        }))
        .await
        .expect("工具调用不应失败");
    let Json(value) = result;
    assert_eq!(value["total"], serde_json::json!(2));
    let note = value["note"].as_str().expect("存在无标注端点时应有顶层 note");
    assert!(
        note.contains("未标注鉴权"),
        "note 应提示 spec 未标注鉴权，实际：{note}"
    );
    // items 内无标注端点 auth 为 null
    let items = value["items"].as_array().expect("应有 items");
    assert!(
        items
            .iter()
            .any(|i| i["path"] == serde_json::json!("/legacy/old") && i["auth"].is_null()),
        "无标注端点 auth 应为 null"
    );
}

#[tokio::test]
async fn list_endpoints_全部有标注_不附note() {
    let handler = fixture_handler();
    // 只筛 /auth/login（带 x-auth）→ 无无标注端点 → 不附 note
    let result = handler
        .list_endpoints(Parameters(ListEndpointsParams {
            tag: None,
            path: Some("/auth/login".to_string()),
            method: None,
            keyword: None,
            limit: 50,
        }))
        .await
        .expect("工具调用不应失败");
    let Json(value) = result;
    assert!(value.get("note").is_none(), "全部有标注时不应附 note");
    assert_eq!(value["items"][0]["auth"], serde_json::json!("public"));
}
