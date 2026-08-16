//! Doc MCP 服务进程内冒烟测试（计划 21 步骤 6，ADR-029）。
//!
//! 参考 rmcp 官方测试模式（tests/test_streamable_http_json_response.rs）：
//! 进程内起 axum + StreamableHttpService，用 rmcp `StreamableHttpClientTransport` 直连，
//! 验证「客户端能握手、能调 4 个工具」的端到端链路。
//!
//! 不依赖真实 openapi.yaml：用构造的最小 SpecDoc（2 个端点 + 2 个 schema）驱动。
//! 用例标记 `#[ignore]`（需网络栈），`cargo test --lib` 默认不跑；CI 按需启用：
//! `cargo test --lib -- integration::mcp_doc_smoke --ignored --nocapture`

// selfcheck:ignore-coverage — 端到端冒烟需网络栈，#[ignore] 默认跳过

use std::sync::Arc;
use std::time::Duration;

use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use rmcp::{RoleClient, ServiceExt};

use crate::mcp_server::handler::{DocMcpHandler, ServerMeta};
use crate::mcp_server::spec::index::EndpointIndex;
use crate::mcp_server::spec::model::SpecDoc;
use crate::mcp_server::spec::schema_query::SchemaResolver;

/// 构造最小 SpecDoc（2 端点 + 2 schema，含 x-auth 与 $ref 嵌套）
fn fixture_spec() -> SpecDoc {
    let yaml = r#"
openapi: 3.1.0
info:
  title: Smoke API
  version: 1.2.3
  description: 冒烟测试契约
tags:
  - name: auth
paths:
  /auth/login:
    post:
      tags: [auth]
      summary: 登录
      x-auth: public
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: '#/components/schemas/LoginRequest'
      responses:
        '200':
          description: ok
          content:
            application/json:
              schema:
                $ref: '#/components/schemas/LoginResponse'
  /message/list:
    get:
      tags: [message]
      summary: 消息列表
      x-auth: jwt
      responses:
        '200':
          description: ok
components:
  schemas:
    LoginRequest:
      type: object
      properties:
        username:
          type: string
    LoginResponse:
      type: object
      properties:
        token:
          type: string
        user:
          $ref: '#/components/schemas/LoginRequest'
"#;
    let v: serde_yml::Value = serde_yml::from_str(yaml).expect("测试 YAML 应可解析");
    SpecDoc::from_value(&v, "smoke.yaml", 1700000000000)
}

/// 进程内启动 doc MCP 服务，返回 (服务 URL, 服务任务句柄)
async fn spawn_doc_mcp_server() -> (String, tokio::task::JoinHandle<()>) {
    let spec = fixture_spec();
    let index = Arc::new(EndpointIndex::build(&spec));
    let resolver = Arc::new(SchemaResolver::new(&spec));
    let meta = Arc::new(ServerMeta::from_spec(&spec));
    let handler = DocMcpHandler::new(index, resolver, meta);

    let config = StreamableHttpServerConfig::default().with_json_response(true);
    let service: StreamableHttpService<_, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(handler.clone()), Default::default(), config);

    let app = axum::Router::new().nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("绑定随机端口失败");
    let addr = listener.local_addr().expect("获取监听地址失败");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/mcp"), handle)
}

/// 建立 rmcp 客户端连接（握手完成）
async fn connect(endpoint: &str) -> RunningService<RoleClient, ()> {
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(endpoint),
    );
    tokio::time::timeout(Duration::from_secs(10), ().serve(transport))
        .await
        .expect("握手超时")
        .expect("握手失败")
}

/// 调用工具并返回结构化结果 JSON
async fn call_tool(
    client: &RunningService<RoleClient, ()>,
    name: &str,
    args: serde_json::Value,
) -> serde_json::Value {
    let mut params = CallToolRequestParams::new(name.to_string());
    if let serde_json::Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        client.call_tool(params),
    )
    .await
    .expect("工具调用超时")
    .expect("工具调用失败");
    assert!(
        result.is_error.unwrap_or(false) == false,
        "工具 {name} 不应返回错误"
    );
    result
        .structured_content
        .expect("工具应返回 structured content")
}

#[tokio::test]
#[ignore]
async fn doc_mcp_4工具_端到端冒烟() {
    let (url, server_handle) = spawn_doc_mcp_server().await;

    // 1. 握手 + 工具清单（rmcp 返回顺序不保证，按集合断言）
    let client = connect(&url).await;
    let tools = client.peer().list_all_tools().await.expect("tools/list 失败");
    let mut names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "get_endpoint".to_string(),
            "get_schema".to_string(),
            "get_server_info".to_string(),
            "list_endpoints".to_string()
        ]
    );

    // 2. get_server_info
    let info = call_tool(&client, "get_server_info", serde_json::json!({})).await;
    assert_eq!(info["title"], serde_json::json!("Smoke API"));
    assert_eq!(info["version"], serde_json::json!("1.2.3"));
    assert_eq!(info["endpoint_count"], serde_json::json!(2));
    assert_eq!(info["schema_count"], serde_json::json!(2));
    assert_eq!(info["tags"][0]["name"], serde_json::json!("auth"));

    // 3. list_endpoints（窄返回 + total）
    let list = call_tool(&client, "list_endpoints", serde_json::json!({})).await;
    assert_eq!(list["total"], serde_json::json!(2));
    assert_eq!(list["items"][0]["path"], serde_json::json!("/auth/login"));
    assert_eq!(list["items"][0]["auth"], serde_json::json!("public"));
    // 过滤：tag=message
    let list = call_tool(
        &client,
        "list_endpoints",
        serde_json::json!({ "tag": "message" }),
    )
    .await;
    assert_eq!(list["total"], serde_json::json!(1));
    assert_eq!(list["items"][0]["path"], serde_json::json!("/message/list"));

    // 4. get_endpoint（完整契约 + auth + note 缺省无）
    let detail = call_tool(
        &client,
        "get_endpoint",
        serde_json::json!({ "method": "POST", "path": "/auth/login" }),
    )
    .await;
    assert_eq!(detail["auth"], serde_json::json!("public"));
    assert_eq!(
        detail["request_body"]["content"]["application/json"]["properties"]["username"]["type"],
        serde_json::json!("string")
    );
    // 响应 200 的 $ref 已展开
    assert_eq!(
        detail["responses"][0]["content"]["application/json"]["properties"]["user"]["properties"]["username"]["type"],
        serde_json::json!("string")
    );

    // 5. get_schema（自包含展开树，循环/嵌套保护生效）
    let schema = call_tool(
        &client,
        "get_schema",
        serde_json::json!({ "name": "LoginResponse", "depth": 3 }),
    )
    .await;
    assert_eq!(schema["type"], serde_json::json!("object"));
    assert_eq!(
        schema["properties"]["user"]["properties"]["username"]["type"],
        serde_json::json!("string")
    );

    // 6. 未找到端点 → 结构化提示（含 suggestions）
    let missing = call_tool(
        &client,
        "get_endpoint",
        serde_json::json!({ "method": "GET", "path": "/no/such" }),
    )
    .await;
    assert!(missing["error"].is_string());
    assert!(missing["suggestions"].is_array());

    client.cancel().await;
    server_handle.abort();
}
